/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Live trading steps of the order ticket: arming LIVE for
 * one account and the dedicated LIVE confirmation.
 *
 * Arming is offered only when the execution engine reports LIVE in the
 * account's modes with trading capabilities AVAILABLE (`modeAvailability`);
 * nothing here can grant LIVE by itself. Arming is server-side: the panel
 * sends the step-up code, the risk acknowledgement and the chosen lifetime
 * to `POST /v1/accounts/{account_id}/live-consent` (the same step-up
 * verification as a deployment's AUTO_LIVE consent) and the engine answers
 * with the account summary whose `live_armed_until_ms` is the end of the
 * arming. Until then the engine blocks manual LIVE orders on the account
 * with `LIVE_NOT_ARMED` (risk-reducing orders still pass), and it re-checks
 * every LIVE order (account permissions, risk limits, kill switches).
 */

'use client';
import {
  LIVE_ARM_DEFAULT_MS,
  LIVE_ARM_DURATIONS,
  liveArmDurationLabel,
  liveArmRequest,
  liveArmText,
  liveConfirmation,
  validStepUpCode,
  type LiveInstrument,
} from '@joseph/chart-trading';
import type {
  AccountSummary,
  ExecutionClient,
  OrderPreview,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {DEMO_STEP_UP_CODE} from '@joseph/mock-provider';
import {useId, useState, type ReactNode} from 'react';
import styles from './trading.module.css';
import {errorMessage} from './ui/hooks';
import {ConfirmDialog, Notice} from './ui/primitives';

/** Props of `ArmLivePanel`. */
export interface ArmLivePanelProps {
  /** Account to arm. */
  account: AccountSummary;
  /** Execution client (verifies the step-up code and arms the account). */
  client: ExecutionClient;
  /** Whether the clients are the DEMO simulation (shows the DEMO code). */
  demo?: boolean;
  /** Why arming is asked again (e.g. the engine reported LIVE_NOT_ARMED). */
  reason?: string | null;
  /**
   * Called once the engine armed the account.
   * @param summary Account summary carrying `live_armed_until_ms`.
   */
  onArmed: (summary: AccountSummary) => void;
  /** Called when the user cancels. */
  onCancel: () => void;
}

/**
 * Returns the message for a refused arming; a rejected step-up code gets an
 * actionable hint.
 * @param err Error thrown by the execution client.
 * @return Message.
 */
function armError(err: unknown): string {
  // Read `body.code` (as `ApiError` carries it) without trusting the shape.
  const code =
    err && typeof err === 'object' && 'body' in err
      ? (err as {body?: {code?: unknown}}).body?.code
      : null;
  if (code === 'STEP_UP_REQUIRED') {
    return translate(
      'The execution engine did not accept the step-up code. Enter the current code from your authenticator app.',
      'features-trading'
    );
  }
  return errorMessage(err);
}

/**
 * Renders the consent step before LIVE: names the account and broker, and
 * requires an explicit acknowledgement, a lifetime and a step-up code that
 * the execution engine verifies before it arms the account.
 * @param props Account, client and callbacks.
 * @return Panel.
 */
export function ArmLivePanel({
  account,
  client,
  demo = false,
  reason = null,
  onArmed,
  onCancel,
}: ArmLivePanelProps): ReactNode {
  const uid = useId();
  const [agreed, setAgreed] = useState(false);
  const [code, setCode] = useState('');
  const [duration, setDuration] = useState(LIVE_ARM_DEFAULT_MS);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ready = agreed && validStepUpCode(code) && !busy;
  const arm = async () => {
    setError(null);
    setBusy(true);
    try {
      const summary = await client.grantAccountLiveConsent(
        account.account_id,
        liveArmRequest(code, duration)
      );
      // Never treat the account as armed without an end time from the engine.
      if (summary.live_armed_until_ms == null) {
        setError(
          translate(
            'The execution engine did not arm this account.',
            'features-trading'
          )
        );
        return;
      }
      onArmed(summary);
    } catch (err) {
      setError(armError(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div
      className={styles.arm}
      role="group"
      aria-label={translate('Arm live trading', 'features-trading')}
      data-testid="arm-live"
    >
      <strong className="j-neg">
        {translate('Arm live trading', 'features-trading')}
      </strong>
      {reason && (
        <div data-testid="arm-live-reason">
          <Notice tone="warning">{reason}</Notice>
        </div>
      )}
      <p className={styles.meta}>{liveArmText(account)}</p>
      <label className="j-check">
        <input
          type="checkbox"
          checked={agreed}
          onChange={e => void setAgreed(e.target.checked)}
        />
        {translate(
          'I understand that orders from this ticket use real money in {{label}}.',
          'features-trading',
          {label: account.label}
        )}
      </label>
      <div className="j-field">
        <label className="j-label" htmlFor={`${uid}-duration`}>
          {translate('Arm for', 'features-trading')}
        </label>
        <select
          id={`${uid}-duration`}
          className="j-select"
          value={duration}
          disabled={busy}
          onChange={e => void setDuration(Number(e.target.value))}
        >
          {LIVE_ARM_DURATIONS.map(option => (
            <option key={option.ms} value={option.ms}>
              {option.label}
            </option>
          ))}
        </select>
      </div>
      <div className="j-field">
        <label className="j-label" htmlFor={`${uid}-step-up`}>
          {translate('Step-up code', 'features-trading')}
        </label>
        <input
          id={`${uid}-step-up`}
          className="j-input j-tabular"
          inputMode="numeric"
          autoComplete="one-time-code"
          maxLength={8}
          value={code}
          disabled={busy}
          onChange={e => void setCode(e.target.value)}
        />
        <span className="j-field__hint">
          {demo
            ? translate(
                'DEMO rehearsal: the simulated execution engine accepts the step-up code {{code}}.',
                'features-trading',
                {code: DEMO_STEP_UP_CODE}
              )
            : translate(
                'The 6 to 8 digit code from your authenticator app. The execution engine verifies it; the terminal never sees your secret.',
                'features-trading'
              )}
        </span>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      <div className={styles.inline}>
        <button type="button" className="j-btn j-btn--ghost" onClick={onCancel}>
          {translate('Stay in paper', 'features-trading')}
        </button>
        <button
          type="button"
          className="j-btn j-btn--ask"
          disabled={!ready}
          data-testid="arm-live-confirm"
          onClick={() => void arm()}
        >
          {busy
            ? translate('Verifying…', 'features-trading')
            : translate('Arm live for {{duration}}', 'features-trading', {
                duration: liveArmDurationLabel(duration),
              })}
        </button>
      </div>
    </div>
  );
}

/** Props of `LiveConfirmDialog`. */
export interface LiveConfirmDialogProps {
  /** Previewed order. */
  preview: OrderPreview;
  /** Instrument of the order (names, ticks and lots). */
  instrument: LiveInstrument;
  /** Account the order goes to. */
  account: AccountSummary;
  /** Whether submission is running. */
  busy: boolean;
  /** Sends the order. */
  onConfirm: () => void;
  /** Closes without sending. */
  onCancel: () => void;
}

/**
 * Renders the dedicated LIVE confirmation naming LIVE money, the broker, the
 * account, the exact action, the quantity (shares and Taiwan lots), price
 * and currency. Confirming stays disabled until the real-money box is
 * checked.
 * @param props Preview, instrument, account and callbacks.
 * @return Dialog.
 */
export function LiveConfirmDialog({
  preview,
  instrument,
  account,
  busy,
  onConfirm,
  onCancel,
}: LiveConfirmDialogProps): ReactNode {
  const [checked, setChecked] = useState(false);
  const content = liveConfirmation(
    preview.normalized,
    instrument,
    account,
    preview.notional
  );
  return (
    <ConfirmDialog
      title={content.title}
      confirmLabel={content.confirmLabel}
      tone="ask"
      busy={busy}
      confirmDisabled={!checked}
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div data-testid="live-confirmation" className={styles.live}>
        <Notice tone="danger">{content.warning}</Notice>
        <dl className={styles.facts}>
          {content.rows.map(([label, value]) => (
            <div key={label} className={styles.factRow}>
              <dt>{label}</dt>
              <dd className="j-tabular">{value}</dd>
            </div>
          ))}
        </dl>
        <label className="j-check">
          <input
            type="checkbox"
            checked={checked}
            onChange={e => void setChecked(e.target.checked)}
          />
          {translate('Send this order with real money', 'features-trading')}
        </label>
      </div>
    </ConfirmDialog>
  );
}
