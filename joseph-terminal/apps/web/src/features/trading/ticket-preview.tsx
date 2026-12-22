/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The order ticket's preview panel: the quantities and
 * prices of the normalized order, its notional, fee, margin and
 * slippage, the risk checks and warnings, and how long the preview is
 * valid. Pure presentation of a server preview.
 */

'use client';
import {
  formatEquityPrice,
  formatFixed,
  formatShares,
  formatStep,
  type InstrumentPrecision,
  type TicketPhase,
} from '@joseph/chart-trading';
import {Decimal, type FeedState, type OrderPreview} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {type ReactNode} from 'react';
import {outcomeClass} from './order-ticket-helpers';
import styles from './trading.module.css';
import {FeedBadge, Notice} from './ui/primitives';

/** Props of the preview panel. */
export interface TicketPreviewProps {
  /** The server preview, present once one has arrived. */
  preview: OrderPreview;
  /** Ticket phase; the countdown shows only while previewed. */
  phase: TicketPhase;
  /** Whether the instrument is a cash equity. */
  equity: boolean;
  /** Instrument precision, or null while it has not loaded. */
  precision: InstrumentPrecision | null;
  /** Canonical base unit of the instrument. */
  base: string;
  /** Quote currency, shown next to the notional. */
  currency: string;
  /** Feed state of the mark price, for the badge. */
  feedState: FeedState | null;
  /** Milliseconds left on the preview. */
  remainingMs: number;
}

/**
 * Renders the preview panel.
 * @param props The preview and the ticket context it reads.
 * @return Panel element.
 */
export function TicketPreview({
  preview,
  phase,
  equity,
  precision,
  base,
  currency,
  feedState,
  remainingMs,
}: TicketPreviewProps): ReactNode {
  return (
    <div
      className={styles.preview}
      data-testid="ticket-preview"
      aria-live="polite"
    >
      <h3>{translate('Preview', 'features-trading')}</h3>
      <dl className={styles.facts}>
        <dt>{translate('Quantity', 'features-trading')}</dt>
        <dd className="j-tabular">
          {equity && precision
            ? formatShares(
                precision,
                Decimal.parse(preview.normalized.quantity_base)
              )
            : precision
              ? `${formatStep(
                  preview.normalized.quantity_base,
                  precision.lot_size
                )} ${base}`
              : `${preview.normalized.quantity_base} ${base}`}
        </dd>
        {preview.normalized.limit_price && (
          <>
            <dt>{translate('Limit', 'features-trading')}</dt>
            <dd className="j-tabular">
              {equity && precision
                ? formatEquityPrice(
                    precision,
                    Decimal.parse(preview.normalized.limit_price)
                  )
                : precision
                  ? formatStep(
                      preview.normalized.limit_price,
                      precision.tick_size
                    )
                  : preview.normalized.limit_price}
            </dd>
          </>
        )}
        {equity && (
          <>
            <dt>{translate('Time in force', 'features-trading')}</dt>
            <dd>{preview.normalized.time_in_force}</dd>
          </>
        )}
        <dt>{translate('Notional', 'features-trading')}</dt>
        <dd className="j-tabular">
          {formatFixed(preview.notional, 2)}
          {equity && currency ? ` ${currency}` : ''}
        </dd>
        <dt>{translate('Estimated fee', 'features-trading')}</dt>
        <dd className="j-tabular">{formatFixed(preview.estimated_fee, 4)}</dd>
        <dt>
          {equity
            ? translate('Cash required', 'features-trading')
            : translate('Margin required', 'features-trading')}
        </dt>
        <dd className="j-tabular">{formatFixed(preview.margin_required, 2)}</dd>
        <dt>{translate('Estimated slippage', 'features-trading')}</dt>
        <dd className="j-tabular">
          {preview.estimated_slippage_pct
            ? `${preview.estimated_slippage_pct}%`
            : translate('None for resting orders', 'features-trading')}
        </dd>
        <dt>
          {equity
            ? translate('Last', 'features-trading')
            : translate('Mark', 'features-trading')}
        </dt>
        <dd className="j-tabular">
          {preview.mark_price ?? '—'}{' '}
          {feedState && <FeedBadge state={feedState} />}
        </dd>
      </dl>
      <p className={styles.meta}>
        {preview.protection.note ||
          (preview.protection.native_stop_loss
            ? translate(
                'Stop-loss is held natively by the venue.',
                'features-trading'
              )
            : translate(
                'The venue has no native stop-loss; any stop is software-managed and not guaranteed.',
                'features-trading'
              ))}
      </p>
      <ul
        className={styles.checks}
        aria-label={translate('Risk checks', 'features-trading')}
      >
        {preview.risk.checks.map(check => (
          <li key={check.check}>
            <span className={outcomeClass(check.outcome)}>
              {check.outcome.toLowerCase()}
            </span>
            <span>{check.message}</span>
          </li>
        ))}
      </ul>
      {preview.warnings.map(w => (
        <p key={w} className={styles.meta}>
          {w}
        </p>
      ))}
      {!preview.allowed && (
        <Notice tone="danger">
          {translate(
            'This order is {{decision}}ed by risk checks. Fix the failing checks and preview again.',
            'features-trading',
            {decision: preview.risk.decision.toLowerCase()}
          )}
        </Notice>
      )}
      {preview.allowed && remainingMs > 0 && phase === 'PREVIEWED' && (
        <p className={styles.meta}>
          {translate('Preview valid for {{seconds}}s', 'features-trading', {
            seconds: Math.ceil(remainingMs / 1000),
          })}
        </p>
      )}
    </div>
  );
}
