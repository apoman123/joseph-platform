/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drawing settings dialog: structured panels for every tool
 * instead of raw JSON. Tabs appear when the tool has them:
 *
 * - Style: colour, width, dash, second colour, extend, stats and price
 *   labels toggles, and the level list of Fibonacci and pitchfork tools
 *   (each level on/off, value, colour, remove, add, reset).
 * - Text: text, colour, size, bold, italic and placement.
 * - Position: entry, take profit and stop loss (↑/↓ step a tick),
 *   account size, risk as a percent or an amount, lot size and "Always
 *   show stats".
 * - Coordinates: price and time per point as the tool has them, in the
 *   chart's time zone; a typed time moves to its bar's open.
 * - Visibility: the intervals the drawing shows on, with quick picks.
 *
 * The dialog edits a working copy; Apply records it as one undoable store
 * update. A locked drawing can be viewed, not changed.
 */

'use client';
import {
  Decimal,
  zonedParts,
  type DrawingDocument,
  type DrawingStyle,
  type StudyIntervalRange,
  type StudyIntervals,
  type Timeframe,
} from '@joseph/contracts';
import {
  DRAWING_INTERVAL_LIMITS,
  DRAWING_INTERVAL_UNITS,
  everyInterval,
  fromTimeframeUp,
  onlyTimeframe,
  showsEveryInterval,
  type DrawingIntervalUnit,
  type DrawingStore,
} from '@joseph/drawing-core';
import {useState, type ReactElement, type ReactNode} from 'react';
import {useTranslation} from 'react-i18next';
import {
  barOpenAt,
  coordinateFields,
  optionsFor,
  readLevels,
  readOptions,
  readPosition,
  stepPrice,
  withLevels,
  withOptions,
  withPosition,
  type DrawingLevel,
  type DrawingOptionValues,
  type DrawingPosition,
} from './drawing-options';
import {ScriptDialog} from './script-dialog';
import styles from './drawing-settings.module.css';

/** Settings tabs. */
export type DrawingSettingsTab =
  'Style' | 'Text' | 'Position' | 'Coordinates' | 'Visibility';

/** Font sizes offered (TradingView's list). */
const FONT_SIZES = [10, 11, 12, 14, 16, 20, 24, 28, 32, 40] as const;

/** Unit labels of the Visibility tab. */
const UNIT_LABELS: Readonly<Record<DrawingIntervalUnit, string>> = {
  seconds: 'Seconds',
  minutes: 'Minutes',
  hours: 'Hours',
  days: 'Days',
  weeks: 'Weeks',
  months: 'Months',
};

/** Levels the add button offers first (TradingView's extra levels). */
const EXTRA_LEVELS = ['1.272', '1.618', '2.618', '-0.27', '-0.618'];

/**
 * Formats an instant as wall time in a time zone for a
 * `datetime-local` field.
 * @param ms Instant, UTC epoch ms.
 * @param timeZone IANA time zone.
 * @return `YYYY-MM-DDTHH:MM:SS`.
 */
export function wallTime(ms: number, timeZone: string): string {
  const p = zonedParts(ms, timeZone);
  const pad = (n: number, width = 2) => String(n).padStart(width, '0');
  return `${pad(p.year, 4)}-${pad(p.month)}-${pad(p.day)}T${pad(p.hour)}:${pad(p.minute)}:${pad(p.second)}`;
}

/**
 * Converts wall time in a time zone to an instant.
 * @param text `YYYY-MM-DDTHH:MM[:SS]` as typed.
 * @param timeZone IANA time zone.
 * @return UTC epoch ms, or null when the text is not a date and time.
 */
export function instantOf(text: string, timeZone: string): number | null {
  const guess = Date.parse(`${text}Z`);
  if (!Number.isFinite(guess)) return null;
  // The zone's offset at the guess, refined once for offset changes.
  let instant = guess;
  for (let i = 0; i < 2; i++) {
    const shown = Date.parse(`${wallTime(instant, timeZone)}Z`);
    instant += guess - shown;
  }
  return instant;
}

/** Dialog props. */
export interface DrawingSettingsProps {
  /** Drawing as opened. */
  doc: DrawingDocument;
  /** Its store. */
  store: DrawingStore;
  /** Display name of the tool. */
  toolName: string;
  /** Tab opened first. */
  initialTab?: DrawingSettingsTab;
  /** Chart timeframe (quick picks). */
  timeframe: Timeframe;
  /** Chart time zone for coordinates. */
  timeZone: string;
  /** Instrument tick size (price steps), or null. */
  tickSize: string | null;
  /** Bar start times of the chart, ascending (bar-open snapping). */
  barTimes: readonly number[];
  /** Bar duration in milliseconds. */
  durationMs: number;
  /** Called after Apply recorded the change. */
  onChange: () => void;
  /** Closes the dialog. */
  onClose: () => void;
}

/**
 * Renders a price input whose ↑/↓ keys step a tick.
 * @param props Label, value, tick size, change callback and lock.
 * @return Input.
 */
export function PriceField({
  label,
  value,
  tickSize,
  disabled,
  onChange,
  onCommit,
  testId,
}: {
  label: string;
  value: string;
  tickSize: string | null;
  disabled?: boolean;
  onChange: (value: string) => void;
  onCommit?: (value: string) => void;
  testId?: string;
}): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <input
      className={`j-input ${styles.price}`}
      inputMode="decimal"
      aria-label={label}
      title={t('{{label}} (↑/↓ steps one tick)', {label})}
      value={value}
      disabled={disabled}
      data-testid={testId}
      onChange={event => void onChange(event.target.value)}
      onBlur={event => void onCommit?.(event.target.value)}
      onKeyDown={event => {
        if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
          event.preventDefault();
          const next = stepPrice(
            value,
            event.key === 'ArrowUp' ? 1 : -1,
            tickSize
          );
          onChange(next);
          onCommit?.(next);
        } else if (event.key === 'Enter') {
          onCommit?.(event.currentTarget.value);
        }
      }}
    />
  );
}

/**
 * Renders a labelled checkbox.
 * @param props Label, state, lock and change callback.
 * @return Label element.
 */
function Check({
  label,
  checked,
  disabled,
  onChange,
}: {
  label: string;
  checked: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}): ReactElement {
  return (
    <label className="j-check">
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={event => void onChange(event.target.checked)}
      />
      {label}
    </label>
  );
}

/**
 * Renders a labelled field.
 * @param props Label and control.
 * @return Label element.
 */
function Field({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}): ReactElement {
  return (
    <label className={styles.field}>
      <span className={styles.label}>{label}</span>
      {children}
    </label>
  );
}

/**
 * Renders the drawing settings dialog.
 * @param props Dialog props.
 * @return Dialog.
 */
export function DrawingSettings(props: DrawingSettingsProps): ReactElement {
  const {t} = useTranslation('shell');
  const {doc, store, tickSize, timeZone, timeframe} = props;
  const options = optionsFor(doc.tool_id);
  const tabs: DrawingSettingsTab[] = [
    'Style',
    ...(options.text ? (['Text'] as const) : []),
    ...(options.position ? (['Position'] as const) : []),
    'Coordinates',
    'Visibility',
  ];
  const [tab, setTab] = useState<DrawingSettingsTab>(
    props.initialTab && tabs.includes(props.initialTab)
      ? props.initialTab
      : 'Style'
  );
  const [draft, setDraft] = useState<DrawingDocument>(doc);
  const [plan, setPlan] = useState<DrawingPosition>(() =>
    readPosition(doc, tickSize)
  );
  const [times, setTimes] = useState(() =>
    doc.anchors.map(anchor => wallTime(anchor.time_ms, timeZone))
  );
  const [error, setError] = useState<string | null>(null);
  const locked = doc.locked;
  const values = readOptions(draft);
  const set = (patch: Partial<DrawingOptionValues>) =>
    void setDraft(current => withOptions(current, patch));
  const setStyle = (patch: Partial<DrawingStyle>) =>
    void setDraft(current => ({
      ...current,
      style: {...current.style, ...patch},
    }));
  const levels = options.levels ? readLevels(draft) : [];
  const setLevels = (next: DrawingLevel[]) =>
    void setDraft(current => withLevels(current, next));
  const intervals = draft.intervals ?? everyInterval();
  const setIntervals = (next: StudyIntervals | null) =>
    void setDraft(current => ({
      ...current,
      timeframe: null,
      intervals: next && showsEveryInterval(next) ? null : next,
    }));
  const setRange = (
    unit: DrawingIntervalUnit,
    patch: Partial<StudyIntervalRange>
  ) =>
    void setIntervals({...intervals, [unit]: {...intervals[unit], ...patch}});

  const apply = () => {
    try {
      let next = draft;
      if (options.position) next = withPosition(next, plan, tickSize);
      const anchors = next.anchors.map((anchor, i) => {
        const fields = coordinateFields(next.tool_id, i);
        if (!fields.time) return anchor;
        const typed = times[i];
        if (
          typed === undefined ||
          typed === wallTime(anchor.time_ms, timeZone)
        ) {
          return anchor;
        }
        const instant = instantOf(typed, timeZone);
        if (instant === null || instant < 0) {
          throw new Error(
            t('Point {{index}} needs a date and time.', {index: i + 1})
          );
        }
        return {
          ...anchor,
          time_ms: barOpenAt(instant, props.barTimes, props.durationMs),
        };
      });
      if (anchors.some(anchor => !Decimal.isValid(anchor.price))) {
        throw new Error(t('Every price must be a number.'));
      }
      next = {...next, anchors, updated_at_ms: Date.now()};
      if (store.find(doc.drawing_id)?.updated_at_ms !== doc.updated_at_ms) {
        throw new Error(
          t(
            'This drawing changed while settings were open. Reopen settings to use its latest version.'
          )
        );
      }
      if (
        !store.update(doc.drawing_id, () => next, 'Change drawing settings')
      ) {
        throw new Error(t('Unlock the drawing before editing it.'));
      }
      props.onChange();
      props.onClose();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    }
  };

  return (
    <ScriptDialog
      title={t('{{name}} settings', {name: props.toolName})}
      onClose={props.onClose}
    >
      <div
        className={styles.tabs}
        role="tablist"
        aria-label={t('Drawing settings')}
      >
        {tabs.map(name => (
          <button
            key={name}
            type="button"
            role="tab"
            className="j-btn j-btn--ghost j-btn--sm"
            aria-selected={tab === name}
            aria-controls="drawing-settings-panel"
            data-testid={`drawing-settings-tab-${name.toLowerCase()}`}
            onClick={() => void setTab(name)}
          >
            {t(name)}
          </button>
        ))}
      </div>
      <fieldset
        id="drawing-settings-panel"
        role="tabpanel"
        aria-label={t(tab)}
        className={styles.panel}
        disabled={locked}
      >
        {locked && (
          <p className={styles.notice}>
            {t('The drawing is locked: unlock it to change its settings.')}
          </p>
        )}
        {tab === 'Style' && (
          <>
            <div className={styles.row}>
              <Field label={t('Colour')}>
                <input
                  type="color"
                  aria-label={t('Line colour')}
                  value={draft.style.color.slice(0, 7)}
                  onChange={event => void setStyle({color: event.target.value})}
                />
              </Field>
              <Field label={t('Width')}>
                <select
                  className="j-select"
                  aria-label={t('Line width')}
                  value={draft.style.line_width}
                  onChange={event =>
                    void setStyle({line_width: Number(event.target.value)})
                  }
                >
                  {[1, 2, 3, 4, 6, 8, 12, 20, 32, 50].map(width => (
                    <option key={width} value={width}>
                      {width}px
                    </option>
                  ))}
                </select>
              </Field>
              <Field label={t('Line style')}>
                <select
                  className="j-select"
                  aria-label={t('Line style')}
                  value={draft.style.line_style}
                  onChange={event =>
                    void setStyle({
                      // The options are exactly the line styles.
                      line_style: event.target
                        .value as DrawingStyle['line_style'],
                    })
                  }
                >
                  <option value="solid">{t('Solid')}</option>
                  <option value="dashed">{t('Dashed')}</option>
                  <option value="dotted">{t('Dotted')}</option>
                </select>
              </Field>
              {options.secondColor && (
                <>
                  <Check
                    label={t('Fill')}
                    checked={values.secondColor !== null}
                    disabled={locked}
                    onChange={on =>
                      void set({
                        secondColor: on ? draft.style.color.slice(0, 7) : null,
                      })
                    }
                  />
                  <Field label={t('Second colour')}>
                    <input
                      type="color"
                      aria-label={t('Second colour')}
                      value={
                        values.secondColor ?? draft.style.color.slice(0, 7)
                      }
                      onChange={event =>
                        void set({secondColor: event.target.value})
                      }
                    />
                  </Field>
                </>
              )}
            </div>
            <div className={styles.row}>
              {options.extend && (
                <>
                  <Check
                    label={t('Extend left')}
                    checked={values.extendLeft}
                    disabled={locked}
                    onChange={on => void set({extendLeft: on})}
                  />
                  <Check
                    label={t('Extend right')}
                    checked={values.extendRight}
                    disabled={locked}
                    onChange={on => void set({extendRight: on})}
                  />
                </>
              )}
              {options.stats && !options.position && (
                <Check
                  label={t('Stats')}
                  checked={values.stats}
                  disabled={locked}
                  onChange={on => void set({stats: on})}
                />
              )}
              {options.priceLabels && (
                <Check
                  label={t('Price labels')}
                  checked={values.priceLabels}
                  disabled={locked}
                  onChange={on => void set({priceLabels: on})}
                />
              )}
            </div>
            {options.levels && (
              <LevelsPanel
                levels={levels}
                color={draft.style.color.slice(0, 7)}
                disabled={locked}
                onChange={setLevels}
                onReset={() =>
                  void setDraft(current => {
                    const reset = withLevels(current, []);
                    // Removing the saved list restores the tool's levels.
                    const props = {
                      ...(reset.props as Record<string, unknown>),
                    };
                    if (current.tool_id.startsWith('reference.')) {
                      const style = {
                        ...(props.reference_style as Record<string, unknown>),
                      };
                      delete style.levels;
                      props.reference_style = style;
                    } else {
                      delete props.levels;
                    }
                    return {...reset, props};
                  })
                }
              />
            )}
          </>
        )}
        {tab === 'Text' && (
          <>
            <Field label={t('Text')}>
              <textarea
                className="j-input"
                aria-label={t('Drawing text')}
                maxLength={2000}
                rows={3}
                value={draft.text ?? ''}
                onChange={event =>
                  void setDraft(current => ({
                    ...current,
                    text: event.target.value,
                  }))
                }
              />
            </Field>
            <div className={styles.row}>
              <Field label={t('Text colour')}>
                <input
                  type="color"
                  aria-label={t('Text colour')}
                  value={values.textColor ?? draft.style.color.slice(0, 7)}
                  onChange={event => void set({textColor: event.target.value})}
                />
              </Field>
              <Field label={t('Size')}>
                <select
                  className="j-select"
                  aria-label={t('Font size')}
                  value={values.fontSize}
                  onChange={event =>
                    void set({fontSize: Number(event.target.value)})
                  }
                >
                  {[...new Set([...FONT_SIZES, values.fontSize])]
                    .sort((a, b) => a - b)
                    .map(size => (
                      <option key={size} value={size}>
                        {size}
                      </option>
                    ))}
                </select>
              </Field>
              <Check
                label={t('Bold')}
                checked={values.bold}
                disabled={locked}
                onChange={on => void set({bold: on})}
              />
              <Check
                label={t('Italic')}
                checked={values.italic}
                disabled={locked}
                onChange={on => void set({italic: on})}
              />
            </div>
            <div
              className={styles.row}
              role="group"
              aria-label={t('Placement')}
            >
              {(['left', 'center', 'right'] as const).map(align => (
                <button
                  key={align}
                  type="button"
                  className="j-btn j-btn--sm"
                  aria-pressed={values.textAlign === align}
                  onClick={() => void set({textAlign: align})}
                >
                  {align === 'center'
                    ? t('Middle')
                    : align === 'left'
                      ? t('Left')
                      : t('Right')}
                </button>
              ))}
              <span className={styles.label}>·</span>
              {(['top', 'middle', 'bottom'] as const).map(valign => (
                <button
                  key={valign}
                  type="button"
                  className="j-btn j-btn--sm"
                  aria-pressed={values.textValign === valign}
                  onClick={() => void set({textValign: valign})}
                >
                  {valign === 'top'
                    ? t('Above')
                    : valign === 'middle'
                      ? t('On')
                      : t('Below')}
                </button>
              ))}
            </div>
          </>
        )}
        {tab === 'Position' && (
          <PositionPanel
            plan={plan}
            tickSize={tickSize}
            onChange={patch =>
              void setPlan(current => ({...current, ...patch}))
            }
          />
        )}
        {tab === 'Coordinates' && (
          <div className={styles.panel}>
            <p className={styles.notice}>
              {t(
                'Times are in {{zone}}; a typed time moves to the open of its bar.',
                {
                  zone: timeZone,
                }
              )}
            </p>
            {draft.anchors.map((anchor, index) => {
              const fields = coordinateFields(draft.tool_id, index);
              if (!fields.time && !fields.price) return null;
              return (
                <div className={styles.row} key={index}>
                  <span className={styles.label}>
                    {t('Point {{index}}', {index: index + 1})}
                  </span>
                  {fields.time && (
                    <input
                      className="j-input"
                      type="datetime-local"
                      step="1"
                      aria-label={t('Point {{index}} time', {index: index + 1})}
                      value={times[index] ?? ''}
                      onChange={event =>
                        void setTimes(current =>
                          current.map((value, i) =>
                            i === index ? event.target.value : value
                          )
                        )
                      }
                    />
                  )}
                  {fields.price && (
                    <PriceField
                      label={t('Point {{index}} price', {index: index + 1})}
                      value={anchor.price}
                      tickSize={tickSize}
                      onChange={price =>
                        void setDraft(current => ({
                          ...current,
                          anchors: current.anchors.map((a, i) =>
                            i === index ? {...a, price} : a
                          ),
                        }))
                      }
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
        {tab === 'Visibility' && (
          <div className={styles.panel}>
            <div
              className={styles.row}
              role="group"
              aria-label={t('Quick picks')}
            >
              <button
                type="button"
                className="j-btn j-btn--sm"
                data-testid="visibility-only"
                onClick={() => void setIntervals(onlyTimeframe(timeframe))}
              >
                {t('Only {{timeframe}}', {timeframe})}
              </button>
              <button
                type="button"
                className="j-btn j-btn--sm"
                onClick={() => void setIntervals(fromTimeframeUp(timeframe))}
              >
                {t('{{timeframe}} and above', {timeframe})}
              </button>
              <button
                type="button"
                className="j-btn j-btn--sm"
                onClick={() => void setIntervals(null)}
              >
                {t('All')}
              </button>
            </div>
            <div className={styles.units}>
              {DRAWING_INTERVAL_UNITS.map(unit => (
                <UnitRow
                  key={unit}
                  unit={unit}
                  range={intervals[unit]}
                  onChange={patch => void setRange(unit, patch)}
                />
              ))}
            </div>
          </div>
        )}
      </fieldset>
      {error && <p role="alert">{error}</p>}
      <div className={styles.row}>
        <button
          type="button"
          className="j-btn j-btn--primary"
          disabled={locked}
          data-testid="drawing-settings-apply"
          onClick={apply}
        >
          {t('Apply')}
        </button>
        <button type="button" className="j-btn" onClick={props.onClose}>
          {t('Cancel')}
        </button>
      </div>
    </ScriptDialog>
  );
}

/**
 * Renders one interval unit of the Visibility tab.
 * @param props Unit, range and change callback.
 * @return Three grid cells.
 */
function UnitRow({
  unit,
  range,
  onChange,
}: {
  unit: DrawingIntervalUnit;
  range: StudyIntervalRange;
  onChange: (patch: Partial<StudyIntervalRange>) => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const limit = DRAWING_INTERVAL_LIMITS[unit];
  const bound = (text: string) =>
    Math.max(1, Math.min(limit, Math.round(Number(text) || 1)));
  return (
    <>
      <label className="j-check">
        <input
          type="checkbox"
          checked={range.enabled}
          aria-label={t('Show on {{unit}}', {
            unit: t(UNIT_LABELS[unit]).toLowerCase(),
          })}
          onChange={event => void onChange({enabled: event.target.checked})}
        />
        {t(UNIT_LABELS[unit])}
      </label>
      <input
        className={`j-input ${range.enabled ? '' : styles.dimmed}`}
        type="number"
        min={1}
        max={limit}
        aria-label={t('{{unit}} from', {unit: t(UNIT_LABELS[unit])})}
        value={range.from}
        onChange={event => void onChange({from: bound(event.target.value)})}
      />
      <input
        className={`j-input ${range.enabled ? '' : styles.dimmed}`}
        type="number"
        min={1}
        max={limit}
        aria-label={t('{{unit}} to', {unit: t(UNIT_LABELS[unit])})}
        value={range.to}
        onChange={event => void onChange({to: bound(event.target.value)})}
      />
    </>
  );
}

/**
 * Renders the level list: each level on/off, value, colour and remove, an
 * add button and a reset to the tool's levels.
 * @param props Levels, default colour, lock and callbacks.
 * @return Table and buttons.
 */
function LevelsPanel({
  levels,
  color,
  disabled,
  onChange,
  onReset,
}: {
  levels: DrawingLevel[];
  color: string;
  disabled: boolean;
  onChange: (levels: DrawingLevel[]) => void;
  onReset: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const update = (index: number, patch: Partial<DrawingLevel>) =>
    void onChange(
      levels.map((level, i) => (i === index ? {...level, ...patch} : level))
    );
  const next =
    EXTRA_LEVELS.find(value => !levels.some(l => l.value === value)) ?? '1';
  return (
    <div className={styles.field}>
      <span className={styles.label}>{t('Levels')}</span>
      <table className={styles.levels} aria-label={t('Levels')}>
        <tbody>
          {levels.map((level, index) => (
            <tr key={index} data-testid="drawing-level">
              <td>
                <input
                  type="checkbox"
                  aria-label={t('Show level {{value}}', {value: level.value})}
                  checked={level.visible}
                  disabled={disabled}
                  onChange={event =>
                    void update(index, {visible: event.target.checked})
                  }
                />
              </td>
              <td>
                <input
                  type="text"
                  className="j-input"
                  inputMode="decimal"
                  aria-label={t('Level {{index}} value', {index: index + 1})}
                  defaultValue={level.value}
                  disabled={disabled}
                  onBlur={event => {
                    const value = event.target.value.trim();
                    if (Decimal.isValid(value)) update(index, {value});
                    else event.target.value = level.value;
                  }}
                />
              </td>
              <td>
                <input
                  type="color"
                  aria-label={t('Level {{value}} colour', {value: level.value})}
                  value={level.color ?? color}
                  disabled={disabled}
                  onChange={event =>
                    void update(index, {color: event.target.value})
                  }
                />
              </td>
              <td>
                <button
                  type="button"
                  className="j-btn j-btn--ghost j-btn--sm"
                  aria-label={t('Remove level {{value}}', {value: level.value})}
                  disabled={disabled}
                  onClick={() =>
                    void onChange(levels.filter((_, i) => i !== index))
                  }
                >
                  ×
                </button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className={styles.row}>
        <button
          type="button"
          className="j-btn j-btn--sm"
          disabled={disabled}
          data-testid="drawing-level-add"
          onClick={() =>
            void onChange([
              ...levels,
              {value: next, color: null, visible: true},
            ])
          }
        >
          {t('Add level {{value}}', {value: next})}
        </button>
        <button
          type="button"
          className="j-btn j-btn--sm"
          disabled={disabled}
          onClick={onReset}
        >
          {t('Reset levels')}
        </button>
      </div>
    </div>
  );
}

/**
 * Renders the position panel.
 * @param props Plan, tick size and change callback.
 * @return Fields.
 */
function PositionPanel({
  plan,
  tickSize,
  onChange,
}: {
  plan: DrawingPosition;
  tickSize: string | null;
  onChange: (patch: Partial<DrawingPosition>) => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className={styles.panel}>
      <div className={styles.row}>
        <Field label={t('Entry')}>
          <PriceField
            label={t('Entry price')}
            value={plan.entry}
            tickSize={tickSize}
            onChange={entry => void onChange({entry})}
          />
        </Field>
        <Field label={t('Take profit')}>
          <PriceField
            label={t('Take profit price')}
            value={plan.target}
            tickSize={tickSize}
            testId="position-target"
            onChange={target => void onChange({target})}
          />
        </Field>
        <Field label={t('Stop loss')}>
          <PriceField
            label={t('Stop loss price')}
            value={plan.stop}
            tickSize={tickSize}
            testId="position-stop"
            onChange={stop => void onChange({stop})}
          />
        </Field>
      </div>
      <div className={styles.row}>
        <Field label={t('Account size')}>
          <input
            className={`j-input ${styles.price}`}
            inputMode="decimal"
            aria-label={t('Account size')}
            value={plan.account}
            onChange={event => void onChange({account: event.target.value})}
          />
        </Field>
        <Field label={plan.riskIsPercent ? t('Risk %') : t('Risk amount')}>
          <input
            className={`j-input ${styles.price}`}
            inputMode="decimal"
            aria-label={t('Risk')}
            value={plan.risk}
            onChange={event => void onChange({risk: event.target.value})}
          />
        </Field>
        <Field label={t('Risk as')}>
          <select
            className="j-select"
            aria-label={t('Risk as')}
            value={plan.riskIsPercent ? 'percent' : 'amount'}
            onChange={event =>
              void onChange({riskIsPercent: event.target.value === 'percent'})
            }
          >
            <option value="percent">{t('% of account')}</option>
            <option value="amount">{t('Amount')}</option>
          </select>
        </Field>
        <Field label={t('Lot size')}>
          <input
            className={`j-input ${styles.price}`}
            inputMode="decimal"
            aria-label={t('Lot size')}
            value={plan.lot}
            onChange={event => void onChange({lot: event.target.value})}
          />
        </Field>
      </div>
      <label className="j-check">
        <input
          type="checkbox"
          checked={plan.alwaysShowStats}
          onChange={event =>
            void onChange({alwaysShowStats: event.target.checked})
          }
        />
        {t('Always show stats')}
      </label>
    </div>
  );
}
