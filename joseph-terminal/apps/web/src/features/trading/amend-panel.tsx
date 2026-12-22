/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The order ticket's amend confirmation: a panel for an
 * order line dragged on the chart. Nothing is amended until the user
 * confirms here.
 */

'use client';
import {formatStep} from '@joseph/chart-trading';
import {ApiError} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import styles from './trading.module.css';
import type {TradingRuntime} from './trading-runtime';
import {errorMessage} from './ui/hooks';
import {Notice} from './ui/primitives';

/** Props of the amend panel. */
export interface AmendPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Trading runtime. */
  runtime: TradingRuntime;
}

/**
 * Renders the confirmation for an order line dragged on the chart. Nothing
 * is amended until the user confirms here.
 * @param props Feature context and trading runtime.
 * @return Panel element, or null when no amendment is pending.
 */
export function AmendPanel({ctx, runtime}: AmendPanelProps): ReactNode {
  const draft = useStore(runtime.amend);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!draft) return null;
  const precision = runtime.precisionFor(draft.order.instrument_id);
  const fmt = (value: string) =>
    precision ? formatStep(value, precision.tick_size) : value;
  const confirm = async () => {
    setBusy(true);
    setError(null);
    try {
      // `expected_version` makes the engine refuse the amendment if the
      // order changed since it was drawn.
      await ctx.clients.execution.amendOrder(draft.order.order_id, {
        [draft.field]: draft.price,
        expected_version: draft.order.version,
      });
      ctx.notifier.notify(
        translate(
          'Amendment sent. The order moves to {{price}} once the venue confirms.',
          'features-trading',
          {price: fmt(draft.price)}
        ),
        'success'
      );
      runtime.amend.set(null);
      void runtime.refreshOrders();
    } catch (err) {
      setError(
        err instanceof ApiError && err.body.code === 'LIVE_NOT_ARMED'
          ? translate(
              'Live trading is not armed for this account. Arm it in the order ticket (Live) before amending LIVE orders.',
              'features-trading'
            )
          : errorMessage(err)
      );
    } finally {
      setBusy(false);
    }
  };
  return (
    <div
      className={styles.amend}
      role="group"
      aria-label={translate('Amend order', 'features-trading')}
      data-testid="amend-panel"
    >
      <p>
        {translate('Move', 'features-trading')} {draft.order.side}{' '}
        {draft.order.order_type.replace('_', '-')} {draft.order.quantity_base}{' '}
        {translate('from', 'features-trading')} {fmt(draft.from)}{' '}
        {translate('to', 'features-trading')}{' '}
        <strong className="j-course">{fmt(draft.price)}</strong>?
      </p>
      {error && <Notice tone="danger">{error}</Notice>}
      <div className={styles.inline}>
        <button
          type="button"
          className="j-btn j-btn--ghost"
          onClick={() => void runtime.amend.set(null)}
          disabled={busy}
        >
          {translate('Keep current price', 'features-trading')}
        </button>
        <button
          type="button"
          className="j-btn j-btn--primary"
          onClick={() => void confirm()}
          disabled={busy}
        >
          {busy
            ? translate('Sending…', 'features-trading')
            : translate('Move order to {{price}}', 'features-trading', {
                price: fmt(draft.price),
              })}
        </button>
      </div>
    </div>
  );
}
