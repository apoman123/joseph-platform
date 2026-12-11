/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alert manager: create, edit, enable and delete alert jobs.
 * A condition is a built-in alert script (price crossing, channel, moving
 * average cross, RSI, volume spike, percent change, breakout), an owned
 * alert, indicator or strategy script, or a quick price alert (price
 * crossing, crossing up or down, greater or less than a value). The market
 * engine evaluates it on one symbol and timeframe with TradingView's
 * frequencies: only once, once per bar and every time on live prices, once
 * per bar close on closed bars. A job may expire, and its message (with
 * `{{ticker}}`-style placeholders) titles it in the list. Matches go to the
 * alert log and the selected notification destinations, never to trading.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import type {
  AlertJob,
  AlertJobInput,
  AlertSubscription,
  CatalogInput,
  CatalogScript,
  JsonValue,
  PriceCondition,
  ScriptVersion,
  Timeframe,
} from '@joseph/contracts';
import type {WritableStore} from '@joseph/feature-registry';
import {useCallback, useEffect, useRef, useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {EmptyState, InstrumentLabel, Notice} from '../trading/ui/primitives';
import {ScriptInputs} from '../trading/ui/script-inputs';
import styles from './alerts.module.css';

/** Timeframes offered for alert conditions. */
const ALERT_TIMEFRAMES: readonly Timeframe[] = [
  '1m',
  '5m',
  '15m',
  '1h',
  '4h',
  '1d',
];

/** How often a job fires. */
export type AlertFrequency = NonNullable<AlertJobInput['frequency']>;

/** Frequency choices with their labels, in the dialog's order. */
export const FREQUENCY_LABELS: Readonly<Record<AlertFrequency, string>> = {
  only_once: 'Only once',
  once_per_bar: 'Once per bar',
  once_per_bar_close: 'Once per bar close',
  every_time: 'Every time',
};

/** Price operators with their labels. */
const OPERATOR_LABELS: Readonly<Record<PriceCondition['operator'], string>> = {
  crossing: 'Crossing',
  crossing_up: 'Crossing up',
  crossing_down: 'Crossing down',
  greater_than: 'Greater than',
  less_than: 'Less than',
};

/** Price sources with their labels. */
const SOURCE_LABELS: Readonly<
  Record<NonNullable<PriceCondition['source']>, string>
> = {
  close: 'Last price',
  open: 'Open',
  high: 'High',
  low: 'Low',
  hl2: 'HL2',
  hlc3: 'HLC3',
  ohlc4: 'OHLC4',
};

/** Expiry choices in days (`never` and `keep` aside). */
const EXPIRY_DAYS: readonly number[] = [1, 7, 30, 90, 365];

/** One day in milliseconds. */
const DAY_MS = 86_400_000;

/** Contract `DecimalString`. */
const DECIMAL = /^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/;

/** Placeholders a message may use. */
const PLACEHOLDER_HINT =
  '{{ticker}} {{exchange}} {{interval}} {{open}} {{high}} {{low}} {{close}} {{volume}} {{time}} {{timenow}}';

/** A condition the dialog can choose. */
export interface AlertCondition {
  /** Catalog id or owned slug. */
  scriptId: string;
  /** 0 for catalog scripts, else the pinned owned version. */
  version: number;
  /** Display title. */
  title: string;
  /** Description for the choice list. */
  description: string;
  /** Declared inputs (owned scripts: their default values). */
  inputs: Record<string, CatalogInput | undefined>;
}

/**
 * Describes a catalog alert as a dialog choice.
 * @param entry Catalog script.
 * @return Condition choice.
 */
export function catalogCondition(entry: CatalogScript): AlertCondition {
  return {
    scriptId: entry.script_id,
    version: 0,
    title: entry.title,
    description: entry.description,
    inputs: entry.inputs,
  };
}

/**
 * Describes an owned script as a dialog choice; its defaults become
 * free-form inputs.
 * @param script Owned alert, indicator or strategy version.
 * @return Condition choice.
 */
export function ownedCondition(script: ScriptVersion): AlertCondition {
  return {
    scriptId: script.script_id,
    version: script.version,
    title: `${script.name} (v${script.version})`,
    description: `Your ${script.kind} script`,
    inputs: Object.fromEntries(
      Object.entries(script.defaults ?? {}).map(([name, value]) => [
        name,
        {
          default: value,
          title: name,
          minimum: null,
          maximum: null,
          options: null,
          step: null,
          group: '',
          tooltip: '',
        },
      ])
    ),
  };
}

/**
 * Returns the list title of a job: the first non-empty line of its
 * message, else its condition's title.
 * @param job Alert job.
 * @return Title.
 */
export function alertTitle(job: AlertJob): string {
  const line = (job.message ?? '')
    .split('\n')
    .map(text => text.trim())
    .find(text => text.length > 0);
  return line ?? (job.title || job.script_id || 'Alert');
}

/**
 * Returns a job's status label: Error, Paused, Triggered, Expired or Active.
 * @param job Alert job.
 * @return Label.
 */
export function alertStatus(job: AlertJob): string {
  if (job.last_error) return 'Error';
  if (!job.enabled) return 'Paused';
  if (job.state === 'triggered') return 'Triggered';
  if (job.state === 'expired') return 'Expired';
  return 'Active';
}

/**
 * Rebuilds a job's saveable request, keeping every configured field.
 * @param job Stored job.
 * @param enabled Whether the saved job evaluates.
 * @return Alert job request.
 */
export function jobInput(job: AlertJob, enabled: boolean): AlertJobInput {
  const price = job.condition === 'price';
  return {
    condition: job.condition ?? 'script',
    script_id: price ? null : job.script_id,
    version: price ? 0 : job.version,
    price: price ? job.price : null,
    instrument_id: job.instrument_id,
    tf: job.tf,
    inputs: price ? {} : (job.inputs ?? {}),
    subscription_ids: job.subscription_ids ?? [],
    enabled,
    history_bars: job.history_bars ?? 500,
    frequency: job.frequency ?? 'once_per_bar_close',
    expires_ms: job.expires_ms ?? null,
    message: job.message ?? '',
  };
}

/** Props of the alert dialog. */
interface AlertDialogProps {
  /** Choices of conditions. */
  conditions: readonly AlertCondition[];
  /** External notification destinations. */
  destinations: readonly AlertSubscription[];
  /** Job being edited, or null for a new alert. */
  editing: AlertJob | null;
  /** Default symbol. */
  instrumentId: string;
  /** Default timeframe. */
  timeframe: Timeframe;
  /**
   * Saves the alert.
   * @param body Alert job request.
   * @return Resolves after saving; rejects with the server's reason.
   */
  onSave(body: AlertJobInput): Promise<void>;
  /** Closes the dialog. */
  onClose(): void;
}

/**
 * Renders the create/edit alert dialog.
 * @param props Choices, defaults and callbacks.
 * @return Dialog element.
 */
function AlertDialog({
  conditions,
  destinations,
  editing,
  instrumentId,
  timeframe,
  onSave,
  onClose,
}: AlertDialogProps): ReactNode {
  const first = conditions[0];
  const [kind, setKind] = useState<'script' | 'price'>(
    editing?.condition ?? 'script'
  );
  const [key, setKey] = useState(
    editing?.script_id
      ? `${editing.script_id}@${editing.version ?? 0}`
      : first
        ? `${first.scriptId}@${first.version}`
        : ''
  );
  const [operator, setOperator] = useState<PriceCondition['operator']>(
    editing?.price?.operator ?? 'crossing'
  );
  const [level, setLevel] = useState(editing?.price?.value ?? '');
  const [source, setSource] = useState<NonNullable<PriceCondition['source']>>(
    editing?.price?.source ?? 'close'
  );
  const [frequency, setFrequency] = useState<AlertFrequency>(
    editing?.frequency ?? 'once_per_bar_close'
  );
  const [expiry, setExpiry] = useState(
    editing?.expires_ms != null ? 'keep' : 'never'
  );
  const [message, setMessage] = useState(editing?.message ?? '');
  const [symbol, setSymbol] = useState(editing?.instrument_id ?? instrumentId);
  const [tf, setTf] = useState<Timeframe>(editing?.tf ?? timeframe);
  const [inputs, setInputs] = useState<Record<string, JsonValue>>(
    editing?.inputs ?? {}
  );
  const [targets, setTargets] = useState<string[]>(
    editing?.subscription_ids ?? []
  );
  const [enabled, setEnabled] = useState(editing?.enabled ?? true);
  const [history, setHistory] = useState(editing?.history_bars ?? 300);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const symbolRef = useRef<HTMLInputElement>(null);
  useEffect(() => symbolRef.current?.focus(), []);
  const condition = conditions.find(c => `${c.scriptId}@${c.version}` === key);
  const builtins = conditions.filter(c => c.version === 0);
  const owned = conditions.filter(c => c.version > 0);
  const levelValid = DECIMAL.test(level.trim());
  const ready =
    Boolean(symbol.trim()) && (kind === 'price' ? levelValid : !!condition);
  const expiresMs = (): number | null => {
    if (expiry === 'keep') return editing?.expires_ms ?? null;
    const days = Number(expiry);
    return expiry === 'never' || !days ? null : Date.now() + days * DAY_MS;
  };
  const submit = async () => {
    if (!ready) return;
    setBusy(true);
    setFailure(null);
    const common = {
      instrument_id: symbol.trim(),
      tf,
      subscription_ids: targets,
      enabled,
      frequency,
      expires_ms: expiresMs(),
      message,
    };
    try {
      await onSave(
        kind === 'price'
          ? {
              ...common,
              condition: 'price',
              script_id: null,
              version: 0,
              inputs: {},
              price: {operator, value: level.trim(), source},
            }
          : {
              ...common,
              condition: 'script',
              script_id: condition?.scriptId ?? null,
              version: condition?.version ?? 0,
              inputs,
              price: null,
              history_bars: history,
            }
      );
      onClose();
    } catch (err) {
      setFailure(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div
      className={styles.backdrop}
      role="presentation"
      onKeyDown={e => e.key === 'Escape' && void onClose()}
    >
      <form
        className={`j-dialog ${styles.dialog}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby="alert-dialog-title"
        onSubmit={e => {
          e.preventDefault();
          void submit();
        }}
      >
        <h2 id="alert-dialog-title" className={styles.dialogTitle}>
          {editing ? 'Edit alert' : 'Create alert'}
        </h2>
        <label className="j-field">
          <span className="j-label">Type</span>
          <select
            className="j-select"
            data-testid="alert-type"
            value={kind}
            onChange={e =>
              void setKind(e.target.value === 'price' ? 'price' : 'script')
            }
          >
            <option value="script">Script alert</option>
            <option value="price">Price alert</option>
          </select>
        </label>
        {kind === 'script' ? (
          <>
            <label className="j-field">
              <span className="j-label">Condition</span>
              <select
                className="j-select"
                data-testid="alert-condition"
                value={key}
                onChange={e => {
                  setKey(e.target.value);
                  setInputs({});
                }}
              >
                <optgroup label="Built-in alerts">
                  {builtins.map(c => (
                    <option
                      key={c.scriptId}
                      value={`${c.scriptId}@0`}
                      title={c.description}
                    >
                      {c.title}
                    </option>
                  ))}
                </optgroup>
                {owned.length > 0 && (
                  <optgroup label="My scripts">
                    {owned.map(c => (
                      <option
                        key={c.scriptId}
                        value={`${c.scriptId}@${c.version}`}
                      >
                        {c.title}
                      </option>
                    ))}
                  </optgroup>
                )}
              </select>
            </label>
            {condition && (
              <p className={styles.hint}>{condition.description}</p>
            )}
          </>
        ) : (
          <div className={styles.dialogGrid}>
            <label className="j-field">
              <span className="j-label">Source</span>
              <select
                className="j-select"
                data-testid="alert-price-source"
                value={source}
                onChange={e =>
                  void setSource(
                    e.target.value as NonNullable<PriceCondition['source']>
                  )
                }
              >
                {Object.entries(SOURCE_LABELS).map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
            <label className="j-field">
              <span className="j-label">Operator</span>
              <select
                className="j-select"
                data-testid="alert-price-operator"
                value={operator}
                onChange={e =>
                  void setOperator(e.target.value as PriceCondition['operator'])
                }
              >
                {Object.entries(OPERATOR_LABELS).map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
            <label className="j-field">
              <span className="j-label">Value</span>
              <input
                className="j-input j-num"
                data-testid="alert-price-value"
                inputMode="decimal"
                value={level}
                aria-invalid={level !== '' && !levelValid}
                onChange={e => void setLevel(e.target.value)}
                placeholder="65000"
              />
            </label>
          </div>
        )}
        <div className={styles.dialogGrid}>
          <label className="j-field">
            <span className="j-label">Symbol</span>
            <input
              ref={symbolRef}
              className="j-input"
              data-testid="alert-symbol"
              value={symbol}
              onChange={e => void setSymbol(e.target.value)}
              placeholder="venue:type:SYMBOL"
            />
          </label>
          <label className="j-field">
            <span className="j-label">Timeframe</span>
            <select
              className="j-select"
              value={tf}
              onChange={e => void setTf(e.target.value as Timeframe)}
            >
              {ALERT_TIMEFRAMES.map(t => (
                <option key={t} value={t}>
                  {t}
                </option>
              ))}
            </select>
          </label>
          {kind === 'script' && condition && (
            <ScriptInputs
              idPrefix="alert-input"
              inputs={condition.inputs}
              values={inputs}
              onChange={(name, value) =>
                void setInputs(current => ({...current, [name]: value}))
              }
            />
          )}
          {kind === 'script' && (
            <label className="j-field" title="Closed bars of context per check">
              <span className="j-label">History bars</span>
              <input
                className="j-input j-num"
                type="number"
                min={2}
                max={2000}
                value={history}
                onChange={e => {
                  const value = Math.floor(Number(e.target.value));
                  if (value >= 2) setHistory(Math.min(value, 2000));
                }}
              />
            </label>
          )}
          <label className="j-field">
            <span className="j-label">Trigger</span>
            <select
              className="j-select"
              data-testid="alert-frequency"
              value={frequency}
              onChange={e =>
                void setFrequency(e.target.value as AlertFrequency)
              }
            >
              {Object.entries(FREQUENCY_LABELS).map(([value, label]) => (
                <option key={value} value={value}>
                  {value === 'every_time' ? `${label} (at most 1/s)` : label}
                </option>
              ))}
            </select>
          </label>
          <label className="j-field">
            <span className="j-label">Expires</span>
            <select
              className="j-select"
              data-testid="alert-expiry"
              value={expiry}
              onChange={e => void setExpiry(e.target.value)}
            >
              <option value="never">Never</option>
              {editing?.expires_ms != null && (
                <option value="keep">
                  {formatUtcDateTime(editing.expires_ms)}
                </option>
              )}
              {EXPIRY_DAYS.map(days => (
                <option key={days} value={String(days)}>
                  In {days} {days === 1 ? 'day' : 'days'}
                </option>
              ))}
            </select>
          </label>
        </div>
        <p className={styles.hint}>
          Only once, once per bar and every time check live prices; once per bar
          close checks each bar when it closes.
        </p>
        <label className="j-field">
          <span className="j-label">Message</span>
          <textarea
            className="j-input"
            data-testid="alert-message"
            rows={3}
            maxLength={1000}
            value={message}
            onChange={e => void setMessage(e.target.value)}
            placeholder="{{ticker}} crossed {{close}}"
          />
        </label>
        <p className={styles.hint}>
          The first line titles the alert. Placeholders: {PLACEHOLDER_HINT}.
          Empty uses the condition&apos;s own message.
        </p>
        <fieldset className={styles.destinations}>
          <legend className="j-label">Notify</legend>
          <p className={styles.hint}>
            Every match is listed in the alert log. External destinations are
            the notification subscriptions you set up under Notifications.
          </p>
          {destinations.map(sub => (
            <label key={sub.subscription_id} className="j-check">
              <input
                type="checkbox"
                checked={targets.includes(sub.subscription_id)}
                onChange={e =>
                  void setTargets(list =>
                    e.target.checked
                      ? [...list, sub.subscription_id]
                      : list.filter(id => id !== sub.subscription_id)
                  )
                }
              />
              {sub.channel.toLowerCase().replace('_', ' ')} · {sub.target}
            </label>
          ))}
        </fieldset>
        <label className="j-check">
          <input
            type="checkbox"
            checked={enabled}
            onChange={e => void setEnabled(e.target.checked)}
          />
          Enabled (evaluates only prices and bars from now on)
        </label>
        {failure && <Notice tone="danger">{failure}</Notice>}
        <div className="j-dialog__actions">
          <button
            type="button"
            className="j-btn j-btn--ghost"
            onClick={onClose}
          >
            Cancel
          </button>
          <button
            type="submit"
            className="j-btn j-btn--primary"
            data-testid="alert-save"
            disabled={busy || !ready}
            aria-busy={busy}
          >
            {busy ? 'Saving…' : editing ? 'Save' : 'Create'}
          </button>
        </div>
      </form>
    </div>
  );
}

/** Props of the alert manager. */
export interface AlertManagerProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /**
   * Set by the Create alert command (Alt+A); the manager opens a new
   * alert's dialog once conditions have loaded, then clears it.
   */
  createRequest?: WritableStore<boolean>;
}

/**
 * Renders the alert jobs with create, edit, enable/disable and delete.
 * @param props Feature context.
 * @return Panel element.
 */
export function AlertManager({
  ctx,
  createRequest,
}: AlertManagerProps): ReactNode {
  const selection = useStore(ctx.selection);
  const scripts = ctx.clients.scripts;
  const [jobs, setJobs] = useState<AlertJob[] | null>(null);
  const [conditions, setConditions] = useState<AlertCondition[]>([]);
  const [destinations, setDestinations] = useState<AlertSubscription[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<AlertJob | 'new' | null>(null);
  const reload = useCallback(async () => {
    try {
      setJobs(await scripts.alerts());
      setError(null);
    } catch (err) {
      setError(errorMessage(err));
    }
  }, [scripts]);
  useEffect(() => {
    let alive = true;
    void reload();
    Promise.all([
      scripts.catalog('alert'),
      scripts.list().catch(() => ({scripts: [] as ScriptVersion[]})),
      ctx.clients.strategy
        .listAlertSubscriptions()
        .catch(() => ({subscriptions: [] as AlertSubscription[]})),
    ]).then(
      ([catalog, mine, subs]) => {
        if (!alive) return;
        setConditions([
          ...catalog.scripts.filter(s => s.enabled).map(catalogCondition),
          ...mine.scripts
            .filter(s => ['alert', 'indicator', 'strategy'].includes(s.kind))
            .map(ownedCondition),
        ]);
        setDestinations(subs.subscriptions);
      },
      (err: unknown) => alive && void setError(errorMessage(err))
    );
    const timer = setInterval(() => void reload(), 30_000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [ctx, scripts, reload]);
  useEffect(() => {
    if (!createRequest) return;
    const open = () => {
      if (createRequest.get() && conditions.length > 0) {
        createRequest.set(false);
        setDialog('new');
      }
    };
    open();
    return createRequest.subscribe(open);
  }, [createRequest, conditions]);
  const save = async (body: AlertJobInput, id?: string) => {
    await scripts.saveAlert(body, id);
    await reload();
  };
  const toggle = async (job: AlertJob, enabled: boolean) => {
    try {
      await save(jobInput(job, enabled), job.job_id);
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  const remove = async (job: AlertJob) => {
    try {
      await scripts.deleteAlert(job.job_id);
      await reload();
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  return (
    <section className={styles.panel} aria-label="Alert manager">
      <div className={styles.toolbar}>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--primary"
          data-testid="alert-create"
          disabled={!conditions.length}
          onClick={() => void setDialog('new')}
        >
          Create alert
        </button>
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">Demo</span>
        )}
        <span className={styles.grow} />
        <span className="j-muted">{jobs?.length ?? 0} alerts</span>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {jobs !== null && jobs.length === 0 ? (
        <EmptyState title="No alerts yet">
          Create an alert to be notified when a condition is met: a price
          crossing or level, or a script condition (channels, moving-average
          crosses, RSI levels, volume spikes, percent moves, breakouts or your
          own scripts), once, once per bar, on bar close or every time.
        </EmptyState>
      ) : (
        <div className={styles.scroll}>
          <table className="j-table" aria-label="Alert jobs">
            <thead>
              <tr>
                <th>Alert</th>
                <th>Instrument</th>
                <th>TF</th>
                <th>Trigger</th>
                <th>Status</th>
                <th className="j-num">Fired</th>
                <th>Last fired</th>
                <th>
                  <span className={styles.srOnly}>Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {(jobs ?? []).map(job => {
                const status = alertStatus(job);
                const title = alertTitle(job);
                const summary = job.title || job.script_id || '';
                const action = !job.enabled
                  ? 'Enable'
                  : status === 'Active' || status === 'Error'
                    ? 'Pause'
                    : 'Restart';
                return (
                  <tr key={job.job_id} data-testid={`alert-job-${job.job_id}`}>
                    <td title={job.script_id ?? undefined}>
                      <div>{title}</div>
                      {summary && summary !== title && (
                        <div className={styles.hint}>{summary}</div>
                      )}
                    </td>
                    <td>
                      <InstrumentLabel instrumentId={job.instrument_id} />
                    </td>
                    <td>{job.tf}</td>
                    <td>
                      {FREQUENCY_LABELS[job.frequency ?? 'once_per_bar_close']}
                    </td>
                    <td>
                      <span
                        data-testid={`alert-state-${job.job_id}`}
                        className={
                          status === 'Error'
                            ? 'j-badge j-badge--stale'
                            : status === 'Active'
                              ? 'j-badge j-badge--live'
                              : 'j-badge'
                        }
                        title={
                          job.last_error ??
                          (job.last_checked_ms
                            ? `Last check ${formatUtcDateTime(job.last_checked_ms)}`
                            : undefined)
                        }
                      >
                        {status}
                      </span>
                      {job.last_error && (
                        <span className={styles.error}> {job.last_error}</span>
                      )}
                    </td>
                    <td className="j-num">{job.emitted ?? 0}</td>
                    <td className="j-tabular">
                      {job.last_fired_ms
                        ? formatUtcDateTime(job.last_fired_ms)
                        : '—'}
                    </td>
                    <td className={styles.actions}>
                      <button
                        type="button"
                        className="j-btn j-btn--sm"
                        onClick={() => void toggle(job, action !== 'Pause')}
                      >
                        {action}
                      </button>
                      <button
                        type="button"
                        className="j-btn j-btn--sm j-btn--ghost"
                        onClick={() => void setDialog(job)}
                      >
                        Edit
                      </button>
                      <button
                        type="button"
                        className="j-btn j-btn--sm j-btn--ghost"
                        onClick={() => void remove(job)}
                      >
                        Delete
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {dialog !== null && (
        <AlertDialog
          conditions={conditions}
          destinations={destinations}
          editing={dialog === 'new' ? null : dialog}
          instrumentId={selection.instrumentId ?? 'mock:perp:BTCUSD'}
          timeframe={selection.timeframe ?? '5m'}
          onSave={body =>
            save(body, dialog === 'new' ? undefined : dialog.job_id)
          }
          onClose={() => void setDialog(null)}
        />
      )}
    </section>
  );
}
