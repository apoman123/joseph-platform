/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Screener editors: the search picker of value-column
 * sources, one value column (timeframe, plot or alert condition, inputs)
 * and one filter (comparison, range or cross against a value or another
 * column).
 */

'use client';
import type {
  CatalogInput,
  ScreenColumn,
  ScreenColumnPin,
  ScreenFilter,
  ScreenSourceOutputs,
  Timeframe,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useMemo, useState, type ReactNode} from 'react';
import {ScriptInputs} from '../trading/ui/script-inputs';
import {
  COLUMN_TIMEFRAMES,
  FILTER_OPS,
  MAX_WITHIN,
  isCross,
  isRange,
} from './screen-model';
import styles from './screener.module.css';

/** A script a value column can read. */
export interface ColumnSource {
  /** Catalog id or own script slug. */
  script_id: string;
  /** Own script version; omitted for catalog scripts. */
  version?: number;
  /** Display name. */
  title: string;
  /** Script role. */
  kind: string;
  /** Picker section, such as "Built-in" or "My scripts". */
  group: string;
  /** One-line description. */
  description: string;
}

/** Most picker entries listed at once. */
const PICKER_LIMIT = 60;

/** Props of `ColumnPicker`. */
export interface ColumnPickerProps {
  /** Every source. */
  sources: readonly ColumnSource[];
  /**
   * Adds a column of a source.
   * @param source Chosen source.
   */
  onPick(source: ColumnSource): void;
  /** Closes the picker. */
  onClose(): void;
}

/**
 * Renders the searchable list of value-column sources.
 * @param props Sources and callbacks.
 * @return Element.
 */
export function ColumnPicker({
  sources,
  onPick,
  onClose,
}: ColumnPickerProps): ReactNode {
  const [query, setQuery] = useState('');
  const shown = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return sources
      .filter(
        source =>
          !needle ||
          `${source.title} ${source.script_id} ${source.description}`
            .toLowerCase()
            .includes(needle)
      )
      .slice(0, PICKER_LIMIT);
  }, [sources, query]);
  return (
    <div
      className={styles.picker}
      role="dialog"
      aria-label={translate('Add a column', 'features-other')}
      data-testid="screener-picker"
    >
      <div className={styles.pickerHead}>
        <input
          className="j-input"
          type="search"
          aria-label={translate(
            'Search indicators and scripts',
            'features-other'
          )}
          data-testid="screener-column-search"
          placeholder={translate(
            'Search indicators and scripts…',
            'features-other'
          )}
          value={query}
          autoFocus
          onChange={e => void setQuery(e.target.value)}
          onKeyDown={e => {
            if (e.key === 'Escape') onClose();
            const [first] = shown;
            if (e.key === 'Enter' && first) onPick(first);
          }}
        />
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          onClick={onClose}
        >
          {translate('Close', 'features-other')}
        </button>
      </div>
      <ul className={styles.pickerList}>
        {shown.map(source => (
          <li key={`${source.script_id}@${source.version ?? 0}`}>
            <button
              type="button"
              className={styles.pickerItem}
              data-testid={`screener-source-${source.script_id}`}
              title={source.description}
              onClick={() => void onPick(source)}
            >
              <span>{source.title}</span>
              <span className={styles.hint}>
                {translate(source.group, 'features-other')} · {source.kind}
              </span>
            </button>
          </li>
        ))}
        {!shown.length && (
          <li className={styles.hint}>
            {translate('Nothing matches.', 'features-other')}
          </li>
        )}
      </ul>
    </div>
  );
}

/**
 * Returns a source's declared inputs as settings fields.
 * @param outputs What the source offers, when loaded.
 * @return Inputs by id.
 */
export function inputSpecs(
  outputs: ScreenSourceOutputs | undefined
): Record<string, CatalogInput | undefined> {
  const specs: Record<string, CatalogInput | undefined> = {};
  for (const [name, raw] of Object.entries(outputs?.inputs ?? {})) {
    if (!raw) continue;
    specs[name] = {
      default: raw.default ?? null,
      title: typeof raw.title === 'string' ? raw.title : name,
      minimum: typeof raw.minimum === 'number' ? raw.minimum : null,
      maximum: typeof raw.maximum === 'number' ? raw.maximum : null,
      options: Array.isArray(raw.options) ? raw.options : null,
      step: typeof raw.step === 'number' ? raw.step : null,
      group: typeof raw.group === 'string' ? raw.group : '',
      tooltip: typeof raw.tooltip === 'string' ? raw.tooltip : '',
    };
  }
  return specs;
}

/** Props of `ColumnEditor`. */
export interface ColumnEditorProps {
  /** Position, for labels. */
  index: number;
  /** The column. */
  column: ScreenColumn;
  /** What its script offers, when loaded. */
  outputs?: ScreenSourceOutputs;
  /** Its pin from the last screen, for the plot names it reported. */
  pin?: ScreenColumnPin;
  /**
   * Replaces the column.
   * @param next New column.
   */
  onChange(next: ScreenColumn): void;
  /** Removes the column. */
  onRemove(): void;
}

/**
 * Renders one value column: title, timeframe, output and inputs.
 * @param props Column, its source's outputs and callbacks.
 * @return Element.
 */
export function ColumnEditor({
  index,
  column,
  outputs,
  pin,
  onChange,
  onRemove,
}: ColumnEditorProps): ReactNode {
  const plots = [
    ...new Set([...(outputs?.plots ?? []), ...(pin?.plots ?? [])]),
  ];
  const conditions = outputs?.alertconditions ?? [];
  const filter = (outputs?.kind ?? pin?.kind) === 'filter';
  const output =
    column.plot != null
      ? `plot:${column.plot}`
      : column.alertcondition != null
        ? `alert:${column.alertcondition}`
        : '';
  const name = column.title || outputs?.title || column.script_id;
  return (
    <fieldset
      className={styles.condition}
      data-testid={`screener-column-${column.column_id}`}
    >
      <legend className={styles.srOnly}>
        {translate('Column {{n}}', 'features-other', {n: index + 1})}
      </legend>
      <div className={styles.conditionHead}>
        <input
          className="j-input"
          aria-label={translate('Column {{n}} title', 'features-other', {
            n: index + 1,
          })}
          placeholder={name}
          maxLength={64}
          value={column.title ?? ''}
          onChange={e => void onChange({...column, title: e.target.value})}
        />
        <select
          className="j-select"
          aria-label={translate('Column {{n}} timeframe', 'features-other', {
            n: index + 1,
          })}
          value={column.tf ?? '1d'}
          onChange={e =>
            void onChange({...column, tf: e.target.value as Timeframe})
          }
        >
          {COLUMN_TIMEFRAMES.map(tf => (
            <option key={tf} value={tf}>
              {tf}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          aria-label={translate('Remove column {{n}}', 'features-other', {
            n: index + 1,
          })}
          onClick={onRemove}
        >
          {translate('Remove', 'features-other')}
        </button>
      </div>
      <p className={styles.hint}>
        {column.column_id} · {outputs?.title ?? column.script_id}
        {filter
          ? ` · ${translate(
              'its decision (1 passes, 0 fails)',
              'features-other'
            )}`
          : ''}
      </p>
      {!filter && (
        <select
          className="j-select"
          aria-label={translate('Column {{n}} output', 'features-other', {
            n: index + 1,
          })}
          value={output}
          onChange={e => {
            const value = e.target.value;
            const next: ScreenColumn = {
              ...column,
              plot: null,
              alertcondition: null,
            };
            if (value.startsWith('plot:')) next.plot = value.slice(5);
            if (value.startsWith('alert:')) {
              next.alertcondition = value.slice(6);
            }
            onChange(next);
          }}
        >
          <option value="">{translate('First plot', 'features-other')}</option>
          {column.plot != null && !plots.includes(column.plot) && (
            <option value={`plot:${column.plot}`}>
              {translate('Plot: {{name}}', 'features-other', {
                name: column.plot,
              })}
            </option>
          )}
          {plots.map(plot => (
            <option key={`p-${plot}`} value={`plot:${plot}`}>
              {translate('Plot: {{name}}', 'features-other', {name: plot})}
            </option>
          ))}
          {[
            ...new Set([
              ...conditions,
              ...(column.alertcondition != null ? [column.alertcondition] : []),
            ]),
          ].map(condition => (
            <option key={`a-${condition}`} value={`alert:${condition}`}>
              {translate('Condition: {{name}}', 'features-other', {
                name: condition,
              })}
            </option>
          ))}
        </select>
      )}
      <div className={styles.inputs}>
        <ScriptInputs
          idPrefix={`screener-column-${column.column_id}`}
          inputs={inputSpecs(outputs)}
          values={column.inputs ?? {}}
          onChange={(input, value) =>
            void onChange({
              ...column,
              inputs: {...(column.inputs ?? {}), [input]: value},
            })
          }
        />
      </div>
    </fieldset>
  );
}

/** Props of `FilterEditor`. */
export interface FilterEditorProps {
  /** Position, for labels. */
  index: number;
  /** The filter. */
  rule: ScreenFilter;
  /** Every column the filter may read, with its label. */
  columns: ReadonlyArray<{id: string; label: string}>;
  /**
   * Replaces the filter.
   * @param next New filter.
   */
  onChange(next: ScreenFilter): void;
  /** Removes the filter. */
  onRemove(): void;
}

/**
 * Parses a number field.
 * @param text Field text.
 * @return The number, or null when empty or invalid.
 */
function numberOf(text: string): number | null {
  if (text.trim() === '') return null;
  const value = Number(text);
  return Number.isFinite(value) ? value : null;
}

/**
 * Renders one filter.
 * @param props Filter, columns and callbacks.
 * @return Element.
 */
export function FilterEditor({
  index,
  rule,
  columns,
  onChange,
  onRemove,
}: FilterEditorProps): ReactNode {
  const n = index + 1;
  const range = isRange(rule.op);
  const cross = isCross(rule.op);
  const against = rule.against ?? '';
  return (
    <fieldset
      className={styles.condition}
      data-testid={`screener-filter-${index}`}
    >
      <legend className={styles.srOnly}>
        {translate('Filter {{n}}', 'features-other', {n})}
      </legend>
      <div className={styles.filterRow}>
        <select
          className="j-select"
          aria-label={translate('Filter {{n}} column', 'features-other', {n})}
          value={rule.column}
          onChange={e => void onChange({...rule, column: e.target.value})}
        >
          {columns.map(column => (
            <option key={column.id} value={column.id}>
              {column.label}
            </option>
          ))}
        </select>
        <select
          className="j-select"
          aria-label={translate('Filter {{n}} operator', 'features-other', {n})}
          value={rule.op}
          onChange={e => {
            const op = e.target.value as ScreenFilter['op'];
            const next: ScreenFilter = {...rule, op};
            if (isRange(op)) {
              next.against = null;
              next.value = rule.value ?? 0;
              next.value2 = rule.value2 ?? rule.value ?? 0;
            } else {
              next.value2 = null;
              if (next.against == null && next.value == null) next.value = 0;
            }
            if (!isCross(op)) next.within = 1;
            onChange(next);
          }}
        >
          {FILTER_OPS.map(op => (
            <option key={op.value} value={op.value}>
              {translate(op.label, 'features-other')}
            </option>
          ))}
        </select>
        {!range && (
          <select
            className="j-select"
            aria-label={translate(
              'Filter {{n}} compares with',
              'features-other',
              {n}
            )}
            value={against}
            onChange={e => {
              const id = e.target.value;
              onChange(
                id
                  ? {...rule, against: id, value: null}
                  : {...rule, against: null, value: rule.value ?? 0}
              );
            }}
          >
            <option value="">{translate('a value', 'features-other')}</option>
            {columns
              .filter(column => column.id !== rule.column)
              .map(column => (
                <option key={column.id} value={column.id}>
                  {column.label}
                </option>
              ))}
          </select>
        )}
        {(range || !against) && (
          <input
            className="j-input j-num"
            type="number"
            aria-label={translate('Filter {{n}} value', 'features-other', {n})}
            value={rule.value ?? ''}
            onChange={e =>
              void onChange({...rule, value: numberOf(e.target.value)})
            }
          />
        )}
        {range && (
          <input
            className="j-input j-num"
            type="number"
            aria-label={translate(
              'Filter {{n}} upper value',
              'features-other',
              {n}
            )}
            value={rule.value2 ?? ''}
            onChange={e =>
              void onChange({...rule, value2: numberOf(e.target.value)})
            }
          />
        )}
        {cross && (
          <label
            className="j-field"
            title={translate(
              'A cross on one of the last N bars',
              'features-other'
            )}
          >
            <span className="j-label">
              {translate('Within bars', 'features-other')}
            </span>
            <input
              className="j-input j-num"
              type="number"
              min={1}
              max={MAX_WITHIN}
              aria-label={translate(
                'Filter {{n}} within bars',
                'features-other',
                {n}
              )}
              value={rule.within ?? 1}
              onChange={e => {
                const within = Math.floor(Number(e.target.value));
                if (within >= 1 && within <= MAX_WITHIN) {
                  onChange({...rule, within});
                }
              }}
            />
          </label>
        )}
        <label
          className="j-check"
          title={translate(
            'Leave out bars that are still forming',
            'features-other'
          )}
        >
          <input
            type="checkbox"
            aria-label={translate(
              'Filter {{n}} closed bars only',
              'features-other',
              {n}
            )}
            checked={rule.closed ?? false}
            onChange={e => void onChange({...rule, closed: e.target.checked})}
          />
          {translate('Closed bars', 'features-other')}
        </label>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          aria-label={translate('Remove filter {{n}}', 'features-other', {n})}
          onClick={onRemove}
        >
          {translate('Remove', 'features-other')}
        </button>
      </div>
    </fieldset>
  );
}
