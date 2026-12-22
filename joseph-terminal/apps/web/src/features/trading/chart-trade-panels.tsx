/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Confirmations for the × buttons on chart tags: cancel a
 * working order, close a position with a reduce-only market order. Like a
 * dragged order line, nothing is sent until the user confirms here, and a
 * close is previewed through the execution engine's risk checks first.
 */

'use client';
import {
  cancelGuard,
  formatStep,
  planClose,
  randomKey,
} from '@joseph/chart-trading';
import type {OrderPreview, Position} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import styles from './trading.module.css';
import type {TradingRuntime} from './trading-runtime';
import {errorMessage} from './ui/hooks';
import {InstrumentLabel, Notice} from './ui/primitives';

/** Props of the panels. */
export interface ChartTradePanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Trading runtime. */
  runtime: TradingRuntime;
}

/**
 * Renders the confirmation for an order's × on the chart.
 * @param props Feature context and trading runtime.
 * @return Panel, or null when no cancel is pending.
 */
export function CancelPanel({ctx, runtime}: ChartTradePanelProps): ReactNode {
  const order = useStore(runtime.cancel);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!order) return null;
  const guard = cancelGuard(order);
  const precision = runtime.precisionFor(order.instrument_id);
  const price = order.limit_price ?? order.trigger_price;
  const at =
    price && precision ? formatStep(price, precision.tick_size) : price;
  const confirm = async () => {
    setBusy(true);
    setError(null);
    try {
      await ctx.clients.execution.cancelOrder(order.order_id);
      ctx.notifier.notify(
        translate(
          'Cancel requested. The order is canceled once the venue confirms.',
          'features-trading'
        ),
        'info'
      );
      runtime.cancel.set(null);
      void runtime.refreshOrders();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div
      className={styles.amend}
      role="group"
      aria-label={translate('Cancel order', 'features-trading')}
      data-testid="cancel-panel"
    >
      <p>
        {at
          ? translate(
              'Cancel {{side}} {{orderType}} {{quantity}} at {{price}}?',
              'features-trading',
              {
                side: order.side,
                orderType: order.order_type.replace('_', '-'),
                quantity: order.quantity_base,
                price: at,
              }
            )
          : translate(
              'Cancel {{side}} {{orderType}} {{quantity}}?',
              'features-trading',
              {
                side: order.side,
                orderType: order.order_type.replace('_', '-'),
                quantity: order.quantity_base,
              }
            )}
      </p>
      {!guard.allowed && <Notice tone="warning">{guard.reason}</Notice>}
      <p className="j-muted">
        {translate(
          'Canceling does not undo fills that already happened.',
          'features-trading'
        )}
      </p>
      {error && <Notice tone="danger">{error}</Notice>}
      <div className={styles.inline}>
        <button
          type="button"
          className="j-btn j-btn--ghost"
          onClick={() => void runtime.cancel.set(null)}
          disabled={busy}
        >
          {translate('Keep order', 'features-trading')}
        </button>
        <button
          type="button"
          className="j-btn j-btn--primary"
          onClick={() => void confirm()}
          disabled={busy || !guard.allowed}
        >
          {busy
            ? translate('Sending…', 'features-trading')
            : translate('Cancel order', 'features-trading')}
        </button>
      </div>
    </div>
  );
}

/**
 * Returns the smallest step matching a decimal's precision (`0.020` →
 * `0.001`); the position carries no lot size.
 * @param value Decimal string.
 * @return Step string.
 */
function stepOf(value: string): string {
  const fraction = value.split('.')[1] ?? '';
  return fraction.length ? `0.${'0'.repeat(fraction.length - 1)}1` : '1';
}

/**
 * Renders the confirmation for a position's × on the chart: a previewed,
 * reduce-only market close of the whole position.
 * @param props Feature context and trading runtime.
 * @return Panel, or null when no close is pending.
 */
export function ClosePanel({ctx, runtime}: ChartTradePanelProps): ReactNode {
  const position = useStore(runtime.close);
  if (!position) return null;
  return (
    <ClosePosition
      key={position.position_id}
      ctx={ctx}
      runtime={runtime}
      position={position}
    />
  );
}

/**
 * Previews and confirms the close of one position.
 * @param props Context, runtime and the position.
 * @return Panel element.
 */
function ClosePosition({
  ctx,
  runtime,
  position,
}: ChartTradePanelProps & {position: Position}): ReactNode {
  const [preview, setPreview] = useState<OrderPreview | null>(null);
  const [key] = useState(() => randomKey());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const symbol = position.instrument_id.split(':')[2] ?? '';
  const plan = planClose(
    position,
    '1',
    'market',
    stepOf(position.quantity_base),
    symbol
  );
  useEffect(() => {
    let alive = true;
    ctx.clients.execution
      .closePositionPreview(position.position_id, {
        fraction: '1',
        order_type: 'market',
      })
      .then(
        result => alive && void setPreview(result),
        (err: unknown) => alive && void setError(errorMessage(err))
      );
    return () => {
      alive = false;
    };
  }, [ctx, position.position_id]);
  // One idempotency key per previewed close: a retry after an error resends
  // the same key, so the engine places at most one order.
  const confirm = async () => {
    if (!preview) return;
    setBusy(true);
    setError(null);
    try {
      const result = await ctx.clients.execution.closePosition(
        position.position_id,
        {
          fraction: '1',
          order_type: 'market',
          preview_token: preview.preview_token,
        },
        key
      );
      ctx.notifier.notify(
        result.orders.length
          ? translate(
              'Close sent as a reduce-only order. The position updates when the venue fills it.',
              'features-trading'
            )
          : translate(
              'The close was blocked by risk checks.',
              'features-trading'
            ),
        result.orders.length ? 'success' : 'error'
      );
      runtime.close.set(null);
      void runtime.refreshOrders();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };
  const failed = preview?.risk.checks.filter(c => c.outcome === 'FAIL') ?? [];
  return (
    <div
      className={styles.amend}
      role="group"
      aria-label={translate('Close position', 'features-trading')}
      data-testid="close-panel"
    >
      <p>
        {translate('Close', 'features-trading')}{' '}
        <InstrumentLabel instrumentId={position.instrument_id} />{' '}
        {position.side} {position.quantity_base}?
      </p>
      <p className="j-muted">
        {'error' in plan
          ? plan.error
          : `${plan.summary}. ${translate('Reduce-only: it can only shrink this position, never flip it.', 'features-trading')}`}
      </p>
      {failed.map(check => (
        <Notice key={check.check} tone="danger">
          {check.message}
        </Notice>
      ))}
      {error && <Notice tone="danger">{error}</Notice>}
      <div className={styles.inline}>
        <button
          type="button"
          className="j-btn j-btn--ghost"
          onClick={() => void runtime.close.set(null)}
          disabled={busy}
        >
          {translate('Keep position', 'features-trading')}
        </button>
        <button
          type="button"
          className="j-btn j-btn--primary"
          onClick={() => void confirm()}
          disabled={busy || !preview?.allowed}
        >
          {busy
            ? translate('Sending…', 'features-trading')
            : preview
              ? translate('Close position', 'features-trading')
              : translate('Previewing…', 'features-trading')}
        </button>
      </div>
    </div>
  );
}
