/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The create/edit alert dialog. A condition is a quick price
 * alert (a level, from the chart: Alt+A, the "+" beside the price scale,
 * right-click, the top bar), a built-in or owned alert script, or a study
 * on the chart: one of its plots crossing a value or another plot, one of
 * its Pine `alertcondition()`s, or any of its `alert()` calls. A study
 * alert pins the study's script and the inputs it runs with on the chart,
 * and runs server-side as an alert job. Each alert can have its own tone
 * and repeat.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import type {
  AlertJob,
  AlertJobInput,
  AlertSubscription,
  JsonValue,
  PriceCondition,
  Timeframe,
} from '@joseph/contracts';
import type {StudyAlertRequest} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {useEffect, useRef, useState, type ReactNode} from 'react';
import {errorMessage} from '../trading/ui/hooks';
import {Notice} from '../trading/ui/primitives';
import {ScriptInputs} from '../trading/ui/script-inputs';
import {
  ALERT_TIMEFRAMES,
  DAY_MS,
  DECIMAL,
  EXPIRY_DAYS,
  FREQUENCY_LABELS,
  OPERATOR_LABELS,
  PLACEHOLDER_HINT,
  SOURCE_LABELS,
  type AlertCondition,
  type AlertFrequency,
} from './alert-model';
import type {AlertPrefill} from './alerts-runtime';
import styles from './alerts.module.css';
import {
  REPEATS,
  TONES,
  TONE_NAMES,
  repeatLabel,
  type SoundSpec,
  type Tone,
} from './sound';

/** A study condition as the API takes it. */
export type StudyCondition = NonNullable<AlertJobInput['study']>;
/** An alert's own sound as the API takes it. */
export type AlertSoundField = NonNullable<AlertJobInput['sound']>;

/** What a study alert can watch, as the condition select's value. */
type StudyChoice = `plot:${string}` | `alertcondition:${string}` | 'alert';

/**
 * Lists a study's alert choices: its plots, its alert conditions and any
 * `alert()` call.
 * @param plots Plot names.
 * @param alertconditions Alert condition titles.
 * @return Choices with their labels.
 */
export function studyChoices(
  plots: readonly string[],
  alertconditions: readonly string[]
): Array<{value: StudyChoice; label: string}> {
  return [
    ...plots.map(name => ({value: `plot:${name}` as const, label: name})),
    ...alertconditions.map(title => ({
      value: `alertcondition:${title}` as const,
      label: title,
    })),
    {
      value: 'alert',
      label: translate('Any alert() function call', 'features-other'),
    },
  ];
}

/**
 * Builds the study condition of a dialog's choices.
 * @param choice Condition select value.
 * @param operator Plot operator.
 * @param against `value` or `plot:<name>`.
 * @param value Level for `value`.
 * @return Condition, or null when incomplete.
 */
export function studyCondition(
  choice: StudyChoice,
  operator: PriceCondition['operator'],
  against: string,
  value: string
): StudyCondition | null {
  if (choice === 'alert') return {kind: 'alert'};
  if (choice.startsWith('alertcondition:')) {
    return {
      kind: 'alertcondition',
      name: choice.slice('alertcondition:'.length),
    };
  }
  const plot = choice.slice('plot:'.length);
  if (against.startsWith('plot:')) {
    return {kind: 'plot', plot, operator, other_plot: against.slice(5)};
  }
  return DECIMAL.test(value.trim())
    ? {kind: 'plot', plot, operator, value: value.trim()}
    : null;
}

/**
 * Returns the condition select value of a stored study condition.
 * @param study Stored condition.
 * @return Choice.
 */
function choiceOf(study: StudyCondition): StudyChoice {
  if (study.kind === 'plot') return `plot:${study.plot ?? ''}`;
  if (study.kind === 'alertcondition') {
    return `alertcondition:${study.name ?? ''}`;
  }
  return 'alert';
}

/** Props of the alert dialog. */
export interface AlertDialogProps {
  /** Choices of script conditions. */
  conditions: readonly AlertCondition[];
  /** External notification destinations. */
  destinations: readonly AlertSubscription[];
  /** Job being edited, or null for a new alert. */
  editing: AlertJob | null;
  /** What a new alert starts with (symbol, timeframe, level or study). */
  prefill?: AlertPrefill | null;
  /** Default symbol. */
  instrumentId: string;
  /** Default timeframe. */
  timeframe: Timeframe;
  /** The user's default sound (named by the "Default" choices). */
  defaultSound: SoundSpec;
  /**
   * Plays a tone once.
   * @param spec Sound.
   */
  onPreview?(spec: SoundSpec): void;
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
export function AlertDialog({
  conditions,
  destinations,
  editing,
  prefill = null,
  instrumentId,
  timeframe,
  defaultSound,
  onPreview,
  onSave,
  onClose,
}: AlertDialogProps): ReactNode {
  const first = conditions[0];
  const study: StudyAlertRequest | null = prefill?.study ?? null;
  const editedStudy = editing?.study ?? null;
  const [kind, setKind] = useState<'script' | 'price' | 'study'>(
    editing
      ? editedStudy
        ? 'study'
        : (editing.condition ?? 'script')
      : study
        ? 'study'
        : prefill?.price !== undefined
          ? 'price'
          : 'script'
  );
  const [key, setKey] = useState(
    editing?.script_id && !editedStudy
      ? `${editing.script_id}@${editing.version ?? 0}`
      : first
        ? `${first.scriptId}@${first.version}`
        : ''
  );
  const [operator, setOperator] = useState<PriceCondition['operator']>(
    editing?.price?.operator ?? editedStudy?.operator ?? 'crossing'
  );
  const [level, setLevel] = useState(
    editing?.price?.value ?? prefill?.price ?? ''
  );
  const [source, setSource] = useState<NonNullable<PriceCondition['source']>>(
    editing?.price?.source ?? 'close'
  );
  // Study choices: those of the chart's study, else the edited condition's.
  const plots = study
    ? study.plots
    : [editedStudy?.plot, editedStudy?.other_plot].filter(
        (name): name is string => typeof name === 'string'
      );
  const alertconditions = study
    ? study.alertconditions
    : editedStudy?.kind === 'alertcondition' && editedStudy.name
      ? [editedStudy.name]
      : [];
  const choices = studyChoices(plots, alertconditions);
  const [choice, setChoice] = useState<StudyChoice>(
    editedStudy ? choiceOf(editedStudy) : (choices[0]?.value ?? 'alert')
  );
  const [against, setAgainst] = useState(
    editedStudy?.other_plot ? `plot:${editedStudy.other_plot}` : 'value'
  );
  const [studyValue, setStudyValue] = useState(editedStudy?.value ?? '');
  const [frequency, setFrequency] = useState<AlertFrequency>(
    editing?.frequency ?? 'once_per_bar_close'
  );
  const [expiry, setExpiry] = useState(
    editing?.expires_ms != null ? 'keep' : 'never'
  );
  const [message, setMessage] = useState(editing?.message ?? '');
  const [symbol, setSymbol] = useState(
    editing?.instrument_id ?? prefill?.instrumentId ?? instrumentId
  );
  const [tf, setTf] = useState<Timeframe>(
    editing?.tf ?? prefill?.timeframe ?? timeframe
  );
  const [inputs, setInputs] = useState<Record<string, JsonValue>>(
    editing?.inputs ?? {}
  );
  const [targets, setTargets] = useState<string[]>(
    editing?.subscription_ids ?? []
  );
  const [enabled, setEnabled] = useState(editing?.enabled ?? true);
  const [history, setHistory] = useState(editing?.history_bars ?? 300);
  const [tone, setTone] = useState<string>(editing?.sound?.tone ?? '');
  const [repeat, setRepeat] = useState<string>(
    editing?.sound?.repeat != null ? String(editing.sound.repeat) : ''
  );
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const firstField = useRef<HTMLInputElement>(null);
  useEffect(() => firstField.current?.focus(), []);
  const condition = conditions.find(c => `${c.scriptId}@${c.version}` === key);
  const builtins = conditions.filter(c => c.version === 0);
  const owned = conditions.filter(c => c.version > 0);
  const levelValid = DECIMAL.test(level.trim());
  const isPlot = choice.startsWith('plot:');
  const studyBody = studyCondition(choice, operator, against, studyValue);
  const ready =
    Boolean(symbol.trim()) &&
    (kind === 'price'
      ? levelValid
      : kind === 'study'
        ? studyBody !== null
        : !!condition);
  const timeframes = ALERT_TIMEFRAMES.includes(tf)
    ? ALERT_TIMEFRAMES
    : [...ALERT_TIMEFRAMES, tf];
  const expiresMs = (): number | null => {
    if (expiry === 'keep') return editing?.expires_ms ?? null;
    const days = Number(expiry);
    return expiry === 'never' || !days ? null : Date.now() + days * DAY_MS;
  };
  const sound = (): AlertSoundField | null => {
    const own: AlertSoundField = {
      ...(tone ? {tone: tone as Tone} : {}),
      ...(repeat !== '' ? {repeat: Number(repeat)} : {}),
    };
    return Object.keys(own).length ? own : null;
  };
  const submit = async () => {
    if (!ready) return;
    setBusy(true);
    setFailure(null);
    const own = sound();
    const common = {
      instrument_id: symbol.trim(),
      tf,
      subscription_ids: targets,
      enabled,
      frequency,
      expires_ms: expiresMs(),
      message,
      ...(own ? {sound: own} : {}),
    };
    let body: AlertJobInput;
    if (kind === 'price') {
      body = {
        ...common,
        condition: 'price',
        script_id: null,
        version: 0,
        inputs: {},
        price: {operator, value: level.trim(), source},
      };
    } else if (kind === 'study' && studyBody) {
      body = {
        ...common,
        condition: 'script',
        script_id: study?.scriptId ?? editing?.script_id ?? null,
        version: study?.version ?? editing?.version ?? 0,
        inputs: study ? structuredClone(study.inputs) : (editing?.inputs ?? {}),
        price: null,
        history_bars: history,
        study: studyBody,
      };
    } else {
      body = {
        ...common,
        condition: 'script',
        script_id: condition?.scriptId ?? null,
        version: condition?.version ?? 0,
        inputs,
        price: null,
        history_bars: history,
      };
    }
    try {
      await onSave(body);
      onClose();
    } catch (err) {
      setFailure(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };
  const studyName = study?.name ?? editing?.title ?? editing?.script_id ?? '';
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
          {editing
            ? translate('Edit alert', 'features-other')
            : translate('Create alert', 'features-other')}
        </h2>
        <label className="j-field">
          <span className="j-label">{translate('Type', 'features-other')}</span>
          <select
            className="j-select"
            data-testid="alert-type"
            value={kind}
            onChange={e =>
              void setKind(e.target.value as 'script' | 'price' | 'study')
            }
          >
            <option value="price">
              {translate('Price alert', 'features-other')}
            </option>
            <option value="script">
              {translate('Script alert', 'features-other')}
            </option>
            {(study || editedStudy) && (
              <option value="study">
                {translate('Indicator: {{name}}', 'features-other', {
                  name: studyName,
                })}
              </option>
            )}
          </select>
        </label>
        {kind === 'study' && (
          <>
            <div className={styles.dialogGrid}>
              <label className="j-field">
                <span className="j-label">
                  {translate('Condition', 'features-other')}
                </span>
                <select
                  className="j-select"
                  data-testid="alert-study-condition"
                  value={choice}
                  onChange={e => void setChoice(e.target.value as StudyChoice)}
                >
                  {choices.map(c => (
                    <option key={c.value} value={c.value}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </label>
              {isPlot && (
                <>
                  <label className="j-field">
                    <span className="j-label">
                      {translate('Operator', 'features-other')}
                    </span>
                    <select
                      className="j-select"
                      data-testid="alert-study-operator"
                      value={operator}
                      onChange={e =>
                        void setOperator(
                          e.target.value as PriceCondition['operator']
                        )
                      }
                    >
                      {Object.entries(OPERATOR_LABELS).map(([value, label]) => (
                        <option key={value} value={value}>
                          {translate(label, 'features-other')}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="j-field">
                    <span className="j-label">
                      {translate('Against', 'features-other')}
                    </span>
                    <select
                      className="j-select"
                      data-testid="alert-study-against"
                      value={against}
                      onChange={e => void setAgainst(e.target.value)}
                    >
                      <option value="value">
                        {translate('Value', 'features-other')}
                      </option>
                      {plots
                        .filter(name => `plot:${name}` !== choice)
                        .map(name => (
                          <option key={name} value={`plot:${name}`}>
                            {name}
                          </option>
                        ))}
                    </select>
                  </label>
                  {against === 'value' && (
                    <label className="j-field">
                      <span className="j-label">
                        {translate('Value', 'features-other')}
                      </span>
                      <input
                        className="j-input j-num"
                        data-testid="alert-study-value"
                        inputMode="decimal"
                        value={studyValue}
                        aria-invalid={
                          studyValue !== '' && !DECIMAL.test(studyValue.trim())
                        }
                        onChange={e => void setStudyValue(e.target.value)}
                        placeholder="70"
                      />
                    </label>
                  )}
                </>
              )}
            </div>
            <p className={styles.hint}>
              {translate(
                'Runs {{name}} on the server with the inputs it has on the chart{{extra}}.',
                'features-other',
                {
                  name: studyName,
                  extra: study ? ` (${summarizeInputs(study.inputs)})` : '',
                }
              )}
            </p>
          </>
        )}
        {kind === 'script' && (
          <>
            <label className="j-field">
              <span className="j-label">
                {translate('Condition', 'features-other')}
              </span>
              <select
                className="j-select"
                data-testid="alert-condition"
                value={key}
                onChange={e => {
                  setKey(e.target.value);
                  setInputs({});
                }}
              >
                <optgroup
                  label={translate('Built-in alerts', 'features-other')}
                >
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
                  <optgroup label={translate('My scripts', 'features-other')}>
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
        )}
        {kind === 'price' && (
          <div className={styles.dialogGrid}>
            <label className="j-field">
              <span className="j-label">
                {translate('Source', 'features-other')}
              </span>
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
                    {translate(label, 'features-other')}
                  </option>
                ))}
              </select>
            </label>
            <label className="j-field">
              <span className="j-label">
                {translate('Operator', 'features-other')}
              </span>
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
                    {translate(label, 'features-other')}
                  </option>
                ))}
              </select>
            </label>
            <label className="j-field">
              <span className="j-label">
                {translate('Value', 'features-other')}
              </span>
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
            <span className="j-label">
              {translate('Symbol', 'features-other')}
            </span>
            <input
              ref={firstField}
              className="j-input"
              data-testid="alert-symbol"
              value={symbol}
              readOnly={kind === 'study'}
              onChange={e => void setSymbol(e.target.value)}
              placeholder="venue:type:SYMBOL"
            />
          </label>
          <label className="j-field">
            <span className="j-label">
              {translate('Timeframe', 'features-other')}
            </span>
            <select
              className="j-select"
              data-testid="alert-timeframe"
              value={tf}
              onChange={e => void setTf(e.target.value as Timeframe)}
            >
              {timeframes.map(t => (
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
          {kind !== 'price' && (
            <label
              className="j-field"
              title={translate(
                'Closed bars of context per check',
                'features-other'
              )}
            >
              <span className="j-label">
                {translate('History bars', 'features-other')}
              </span>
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
            <span className="j-label">
              {translate('Trigger', 'features-other')}
            </span>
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
                  {value === 'every_time'
                    ? `${translate(label, 'features-other')} ${translate('(at most 1/s)', 'features-other')}`
                    : translate(label, 'features-other')}
                </option>
              ))}
            </select>
          </label>
          <label className="j-field">
            <span className="j-label">
              {translate('Expires', 'features-other')}
            </span>
            <select
              className="j-select"
              data-testid="alert-expiry"
              value={expiry}
              onChange={e => void setExpiry(e.target.value)}
            >
              <option value="never">
                {translate('Never', 'features-other')}
              </option>
              {editing?.expires_ms != null && (
                <option value="keep">
                  {formatUtcDateTime(editing.expires_ms)}
                </option>
              )}
              {EXPIRY_DAYS.map(days => (
                <option key={days} value={String(days)}>
                  {days === 1
                    ? translate('In {{days}} day', 'features-other', {days})
                    : translate('In {{days}} days', 'features-other', {days})}
                </option>
              ))}
            </select>
          </label>
        </div>
        <p className={styles.hint}>
          {translate(
            'Only once, once per bar and every time check live prices; once per bar close checks each bar when it closes.',
            'features-other'
          )}
        </p>
        <label className="j-field">
          <span className="j-label">
            {translate('Message', 'features-other')}
          </span>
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
          {translate(
            "The first line titles the alert. Placeholders: {{placeholders}}. Empty uses the condition's own message.",
            'features-other',
            {placeholders: PLACEHOLDER_HINT}
          )}
        </p>
        <div className={styles.dialogGrid}>
          <label className="j-field">
            <span className="j-label">
              {translate('Sound', 'features-other')}
            </span>
            <select
              className="j-select"
              data-testid="alert-sound-tone"
              value={tone}
              onChange={e => void setTone(e.target.value)}
            >
              <option value="">
                {translate('Default ({{name}})', 'features-other', {
                  name: translate(
                    TONE_NAMES[defaultSound.tone],
                    'features-other'
                  ),
                })}
              </option>
              {TONES.map(t => (
                <option key={t} value={t}>
                  {TONE_NAMES[t]}
                </option>
              ))}
            </select>
          </label>
          <label className="j-field">
            <span className="j-label">
              {translate('Repeat', 'features-other')}
            </span>
            <select
              className="j-select"
              data-testid="alert-sound-repeat"
              value={repeat}
              onChange={e => void setRepeat(e.target.value)}
            >
              <option value="">
                {translate('Default ({{name}})', 'features-other', {
                  name: repeatLabel(defaultSound.repeat),
                })}
              </option>
              {REPEATS.map(n => (
                <option key={n} value={String(n)}>
                  {repeatLabel(n)}
                </option>
              ))}
            </select>
          </label>
          {onPreview && (
            <button
              type="button"
              className="j-btn j-btn--sm"
              data-testid="alert-sound-play"
              onClick={() =>
                void onPreview({
                  ...defaultSound,
                  tone: (tone || defaultSound.tone) as Tone,
                })
              }
            >
              {translate('Play', 'features-other')}
            </button>
          )}
        </div>
        <fieldset className={styles.destinations}>
          <legend className="j-label">
            {translate('Notify', 'features-other')}
          </legend>
          <p className={styles.hint}>
            {translate(
              'Every match is listed in the alert log and shown in the app. External destinations are the notification subscriptions you set up under Notifications.',
              'features-other'
            )}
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
          {translate(
            'Enabled (evaluates only prices and bars from now on)',
            'features-other'
          )}
        </label>
        {failure && <Notice tone="danger">{failure}</Notice>}
        <div className="j-dialog__actions">
          <button
            type="button"
            className="j-btn j-btn--ghost"
            onClick={onClose}
          >
            {translate('Cancel', 'features-other')}
          </button>
          <button
            type="submit"
            className="j-btn j-btn--primary"
            data-testid="alert-save"
            disabled={busy || !ready}
            aria-busy={busy}
          >
            {busy
              ? translate('Saving…', 'features-other')
              : editing
                ? translate('Save', 'features-other')
                : translate('Create', 'features-other')}
          </button>
        </div>
      </form>
    </div>
  );
}

/**
 * Summarizes a study's inputs for the dialog's hint.
 * @param inputs Inputs.
 * @return Text such as `length 14, source close`, or `default inputs`.
 */
export function summarizeInputs(
  inputs: Readonly<Record<string, unknown>>
): string {
  const parts = Object.entries(inputs)
    .filter(([, value]) => typeof value !== 'object' || value === null)
    .map(([name, value]) => `${name} ${String(value)}`);
  return parts.length
    ? parts.join(', ')
    : translate('default inputs', 'features-other');
}
