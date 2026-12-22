/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alerts: strategy entries and exits and alert-job events
 * (the alert log) newest first with filters, sorting, local
 * acknowledgment, snooze and dismiss, the signal's levels and message, and
 * a jump to the exact venue, instrument and bar on the chart.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import type {Severity, Signal, SignalKind} from '@joseph/contracts';
import type {WritableStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {Fragment, useEffect, useMemo, useState, type ReactNode} from 'react';
import {
  SIGNAL_SORTS,
  SNOOZE_MINUTES,
  isSnoozed,
  setDismissed,
  snooze,
  snoozeLabel,
  sortSignals,
  type SignalSort,
  type SignalTriage,
} from './ranking';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {
  EmptyState,
  FeedBadge,
  InstrumentLabel,
  Notice,
  SideText,
} from '../trading/ui/primitives';
import styles from './alerts.module.css';

/** Alert feature state shared by views. */
export interface AlertsState {
  /** Signals newest first. */
  signals: readonly Signal[];
  /** Message of the last failed load, or null. */
  error: string | null;
  /** Whether the first load finished. */
  loaded: boolean;
}

/** Props of the alerts panel. */
export interface AlertsPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Signal state. */
  state: WritableStore<AlertsState>;
  /** Acknowledged signal ids. */
  acked: WritableStore<readonly string[]>;
  /** Snoozed and dismissed signals. */
  triage: WritableStore<SignalTriage>;
}

/** Kind filter groups; `kinds: null` shows every kind. */
const FILTERS: ReadonlyArray<{
  id: string;
  label: string;
  kinds: readonly SignalKind[] | null;
}> = [
  {id: 'all', label: 'All', kinds: null},
  {id: 'entries', label: 'Entries', kinds: ['ENTRY_CONFIRMED']},
  {id: 'exits', label: 'Exits', kinds: ['POSITION_EXITED']},
  {id: 'alerts', label: 'Alert log', kinds: ['CUSTOM_ALERT']},
];

/** Human labels of signal kinds. */
const KIND_LABELS: Readonly<Record<SignalKind, string>> = {
  ENTRY_CONFIRMED: 'Entry',
  POSITION_EXITED: 'Position exited',
  CUSTOM_ALERT: 'Alert',
};

/** Badge class per signal kind. */
const KIND_BADGES: Readonly<Partial<Record<SignalKind, string>>> = {
  ENTRY_CONFIRMED: 'j-badge j-badge--live',
  POSITION_EXITED: 'j-badge j-badge--muted',
};

/**
 * Renders the alerts panel.
 * @param props Feature context and the feature's signal, acknowledgment and
 *     triage stores.
 * @return Panel element.
 */
export function AlertsPanel({
  ctx,
  state,
  acked,
  triage,
}: AlertsPanelProps): ReactNode {
  const {signals, error, loaded} = useStore(state);
  const ackedIds = useStore(acked);
  const triaged = useStore(triage);
  const [filter, setFilter] = useState('all');
  const [severity, setSeverity] = useState<Severity | ''>('');
  const [showAcked, setShowAcked] = useState(false);
  const [showHidden, setShowHidden] = useState(false);
  const [sort, setSort] = useState<SignalSort>('newest');
  const [open, setOpen] = useState<string | null>(null);
  // A coarse clock: snoozes wake within 30 s of their time.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => void setNow(Date.now()), 30_000);
    return () => void clearInterval(timer);
  }, []);
  const hiddenCount = signals.filter(
    s =>
      triaged.dismissed.includes(s.signal_id) ||
      isSnoozed(triaged, s.signal_id, now)
  ).length;
  const visible = useMemo(() => {
    const kinds = FILTERS.find(f => f.id === filter)?.kinds ?? null;
    return sortSignals(
      signals.filter(
        s =>
          (!kinds || kinds.includes(s.kind)) &&
          (!severity || s.severity === severity) &&
          (showAcked || !ackedIds.includes(s.signal_id)) &&
          (showHidden ||
            (!triaged.dismissed.includes(s.signal_id) &&
              !isSnoozed(triaged, s.signal_id, now)))
      ),
      sort
    );
  }, [
    signals,
    filter,
    severity,
    showAcked,
    showHidden,
    ackedIds,
    triaged,
    now,
    sort,
  ]);

  const focus = (signal: Signal) => {
    ctx.select({
      instrumentId: signal.instrument_id,
      timeframe: signal.timeframe,
    });
    ctx.events.emit('signal.focus', {
      instrumentId: signal.instrument_id,
      timeframe: signal.timeframe,
      timeMs: signal.bar_start_ms,
    });
  };
  // Only the newest 500 acknowledgments are kept, so settings stay bounded.
  const acknowledge = (id: string) =>
    void acked.set([id, ...ackedIds.filter(x => x !== id)].slice(0, 500));

  return (
    <section
      className={styles.panel}
      aria-label={translate('Alerts', 'features-other')}
    >
      <div className={styles.toolbar}>
        <div
          className="j-segmented"
          role="group"
          aria-label={translate('Signal kind', 'features-other')}
        >
          {FILTERS.map(f => (
            <button
              key={f.id}
              type="button"
              aria-pressed={filter === f.id}
              onClick={() => void setFilter(f.id)}
            >
              {translate(f.label, 'features-other')}
            </button>
          ))}
        </div>
        <label className={styles.inline}>
          <span className="j-label">
            {translate('Severity', 'features-other')}
          </span>
          <select
            className="j-select"
            value={severity}
            onChange={e => void setSeverity(e.target.value as Severity | '')}
          >
            <option value="">{translate('Any', 'features-other')}</option>
            <option value="ENTRY">
              {translate('Entry', 'features-other')}
            </option>
            <option value="WARNING">
              {translate('Warning', 'features-other')}
            </option>
            <option value="INFO">{translate('Info', 'features-other')}</option>
            <option value="CRITICAL">
              {translate('Critical', 'features-other')}
            </option>
          </select>
        </label>
        <label className={styles.inline}>
          <span className="j-label">{translate('Sort', 'features-other')}</span>
          <select
            className="j-select"
            value={sort}
            data-testid="alerts-sort"
            onChange={e => void setSort(e.target.value as SignalSort)}
          >
            {SIGNAL_SORTS.map(option => (
              <option key={option.id} value={option.id}>
                {translate(option.label, 'features-other')}
              </option>
            ))}
          </select>
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={showAcked}
            onChange={e => void setShowAcked(e.target.checked)}
          />
          {translate('Show acknowledged', 'features-other')}
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={showHidden}
            data-testid="alerts-show-hidden"
            onChange={e => void setShowHidden(e.target.checked)}
          />
          {translate('Show snoozed and dismissed{{count}}', 'features-other', {
            count: hiddenCount > 0 ? ` (${hiddenCount})` : '',
          })}
        </label>
        <span className={styles.grow} />
        <span className="j-muted">
          {translate('{{count}} shown', 'features-other', {
            count: visible.length,
          })}
        </span>
      </div>
      {error && (
        <Notice tone="danger">
          {translate(
            'Signals could not be loaded: {{error}}',
            'features-other',
            {
              error,
            }
          )}
        </Notice>
      )}
      {loaded && visible.length === 0 ? (
        <EmptyState title={translate('No signals to show', 'features-other')}>
          {translate(
            'Signals appear here when an active strategy or an enabled alert evaluates a closed bar. Create an alert in the Alert manager, or activate a strategy in alerts-only or paper mode.',
            'features-other'
          )}
        </EmptyState>
      ) : (
        <div className={styles.scroll}>
          <table
            className="j-table"
            aria-label={translate('Signals', 'features-other')}
          >
            <thead>
              <tr>
                <th>{translate('Bar close', 'features-other')}</th>
                <th>{translate('Signal', 'features-other')}</th>
                <th>{translate('Instrument', 'features-other')}</th>
                <th>{translate('Side', 'features-other')}</th>
                <th>{translate('TF', 'features-other')}</th>
                <th className="j-num">R:R</th>
                <th>{translate('Strategy', 'features-other')}</th>
                <th>{translate('Data', 'features-other')}</th>
                <th>
                  <span className={styles.srOnly}>
                    {translate('Actions', 'features-other')}
                  </span>
                </th>
              </tr>
            </thead>
            <tbody>
              {visible.map(signal => {
                const expanded = open === signal.signal_id;
                const isAcked = ackedIds.includes(signal.signal_id);
                const isDismissed = triaged.dismissed.includes(
                  signal.signal_id
                );
                const snoozedUntil = isSnoozed(triaged, signal.signal_id, now)
                  ? triaged.snoozed[signal.signal_id]
                  : undefined;
                return (
                  <Fragment key={signal.signal_id}>
                    <tr
                      className={isAcked ? 'j-row--muted' : undefined}
                      data-testid={`signal-${signal.signal_id}`}
                    >
                      <td className="j-tabular">
                        {formatUtcDateTime(signal.bar_close_ms)}
                      </td>
                      <td>
                        <button
                          type="button"
                          className={styles.expand}
                          aria-expanded={expanded}
                          onClick={() =>
                            void setOpen(expanded ? null : signal.signal_id)
                          }
                        >
                          <span
                            className={KIND_BADGES[signal.kind] ?? 'j-badge'}
                          >
                            {translate(
                              KIND_LABELS[signal.kind],
                              'features-other'
                            )}
                          </span>
                        </button>
                      </td>
                      <td>
                        <InstrumentLabel instrumentId={signal.instrument_id} />
                      </td>
                      <td>
                        <SideText
                          side={
                            signal.direction === 'NONE'
                              ? 'flat'
                              : signal.direction
                          }
                        />
                      </td>
                      <td>{signal.timeframe}</td>
                      <td className="j-num">{signal.rr ?? '—'}</td>
                      <td
                        className={styles.strategy}
                        title={signal.strategy_version_id}
                      >
                        {signal.strategy_version_id}
                      </td>
                      <td>
                        <FeedBadge state={signal.data_source} />
                      </td>
                      <td className={styles.actions}>
                        <button
                          type="button"
                          className="j-btn j-btn--sm"
                          onClick={() => void focus(signal)}
                        >
                          {translate('Show on chart', 'features-other')}
                        </button>
                        {!isAcked && (
                          <button
                            type="button"
                            className="j-btn j-btn--sm j-btn--ghost"
                            onClick={() => void acknowledge(signal.signal_id)}
                          >
                            {translate('Acknowledge', 'features-other')}
                          </button>
                        )}
                        {snoozedUntil !== undefined ? (
                          <button
                            type="button"
                            className="j-btn j-btn--sm j-btn--ghost"
                            title={translate(
                              'Snoozed {{label}}',
                              'features-other',
                              {
                                label: snoozeLabel(snoozedUntil, now),
                              }
                            )}
                            onClick={() =>
                              void triage.update(t => {
                                const {[signal.signal_id]: _gone, ...rest} =
                                  t.snoozed;
                                return {...t, snoozed: rest};
                              })
                            }
                          >
                            {translate('Wake', 'features-other')}
                          </button>
                        ) : (
                          <label className={styles.snooze}>
                            <span className={styles.srOnly}>
                              {translate('Snooze signal', 'features-other')}
                            </span>
                            <select
                              className="j-select"
                              aria-label={translate('Snooze', 'features-other')}
                              // Always back on the prompt: the select acts
                              // as a menu of durations.
                              value=""
                              data-testid="signal-snooze"
                              onChange={e => {
                                const minutes = Number(e.target.value);
                                if (minutes > 0) {
                                  triage.update(t =>
                                    snooze(
                                      t,
                                      signal.signal_id,
                                      minutes,
                                      Date.now()
                                    )
                                  );
                                }
                              }}
                            >
                              <option value="">
                                {translate('Snooze', 'features-other')}
                              </option>
                              {SNOOZE_MINUTES.map(minutes => (
                                <option key={minutes} value={minutes}>
                                  {minutes >= 60
                                    ? translate(
                                        '{{hours}} h',
                                        'features-other',
                                        {
                                          hours: minutes / 60,
                                        }
                                      )
                                    : translate(
                                        '{{minutes}} min',
                                        'features-other',
                                        {
                                          minutes,
                                        }
                                      )}
                                </option>
                              ))}
                            </select>
                          </label>
                        )}
                        <button
                          type="button"
                          className="j-btn j-btn--sm j-btn--ghost"
                          data-testid="signal-dismiss"
                          onClick={() =>
                            void triage.update(t =>
                              setDismissed(t, signal.signal_id, !isDismissed)
                            )
                          }
                        >
                          {isDismissed
                            ? translate('Restore', 'features-other')
                            : translate('Dismiss', 'features-other')}
                        </button>
                      </td>
                    </tr>
                    {expanded && (
                      <tr className={styles.detail}>
                        <td colSpan={9}>
                          <div
                            role="group"
                            aria-label={translate(
                              'Signal details',
                              'features-other'
                            )}
                          >
                            <dl className={styles.facts}>
                              {signal.message && (
                                <>
                                  <dt>
                                    {translate('Message', 'features-other')}
                                  </dt>
                                  <dd>{signal.message}</dd>
                                </>
                              )}
                              {signal.condition && (
                                <>
                                  <dt>
                                    {translate('Condition', 'features-other')}
                                  </dt>
                                  <dd>{signal.condition}</dd>
                                </>
                              )}
                              {signal.entry_price && (
                                <>
                                  <dt>
                                    {translate('Levels', 'features-other')}
                                  </dt>
                                  <dd>
                                    {translate(
                                      'Entry {{entry}}, stop {{stop}}, target {{target}}',
                                      'features-other',
                                      {
                                        entry: signal.entry_price,
                                        stop: signal.stop_price ?? '—',
                                        target: signal.target_price ?? '—',
                                      }
                                    )}
                                  </dd>
                                </>
                              )}
                              <dt>{translate('Mode', 'features-other')}</dt>
                              <dd>
                                {signal.mode.toLowerCase().replace('_', ' ')}
                              </dd>
                              <dt>{translate('Severity', 'features-other')}</dt>
                              <dd>{signal.severity.toLowerCase()}</dd>
                            </dl>
                          </div>
                        </td>
                      </tr>
                    )}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
