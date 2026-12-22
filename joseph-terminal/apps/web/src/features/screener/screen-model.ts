/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure screener helpers: the fixed columns, column ids and
 * labels, sorting, number formatting, the default screen and the
 * migration of the earlier filter-script presets to saved setups.
 */

import type {
  MarketType,
  ScreenColumn,
  ScreenColumnPin,
  ScreenFilter,
  ScreenInput,
  ScreenRow,
  ScreenSourceOutputs,
  ScreenView,
  ScreenerSetupInput,
  Timeframe,
  Venue,
} from '@joseph/contracts';
import {getActiveIntlTag, translate} from '@joseph/i18n';

/** Fixed metric column ids, in display order. */
export const FIXED_COLUMNS = [
  'price',
  'change',
  'change_pct',
  'volume',
  'perf_1w',
  'perf_1m',
  'perf_3m',
  'perf_6m',
  'perf_ytd',
  'perf_1y',
] as const;

/** Header labels of the fixed columns. */
export const FIXED_LABELS: Readonly<Record<string, string>> = {
  price: 'Price',
  change: 'Chg',
  change_pct: 'Chg %',
  volume: 'Volume',
  perf_1w: 'Perf 1W',
  perf_1m: 'Perf 1M',
  perf_3m: 'Perf 3M',
  perf_6m: 'Perf 6M',
  perf_ytd: 'Perf YTD',
  perf_1y: 'Perf 1Y',
};

/** Columns shown as signed percentages. */
const PERCENT = new Set([
  'change_pct',
  'perf_1w',
  'perf_1m',
  'perf_3m',
  'perf_6m',
  'perf_ytd',
  'perf_1y',
]);

/** Most value columns of a screen. */
export const MAX_COLUMNS = 15;

/** Most filters of a screen. */
export const MAX_FILTERS = 20;

/** Most bars a crossed filter looks back. */
export const MAX_WITHIN = 20;

/** Bar timeframes a value column can read. */
export const COLUMN_TIMEFRAMES: readonly Timeframe[] = [
  '5m',
  '15m',
  '1h',
  '4h',
  '1d',
  '1w',
];

/** Filter operators with their labels. */
export const FILTER_OPS: ReadonlyArray<{
  value: ScreenFilter['op'];
  label: string;
}> = [
  {value: 'above', label: 'above'},
  {value: 'below', label: 'below'},
  {value: 'at_least', label: 'at least'},
  {value: 'at_most', label: 'at most'},
  {value: 'equal', label: 'equal to'},
  {value: 'not_equal', label: 'not equal to'},
  {value: 'between', label: 'between'},
  {value: 'outside', label: 'outside'},
  {value: 'crossed_above', label: 'crossed above'},
  {value: 'crossed_below', label: 'crossed below'},
];

/**
 * Tells whether an operator looks for a cross.
 * @param op Operator.
 * @return True for crossed above and below.
 */
export function isCross(op: ScreenFilter['op']): boolean {
  return op === 'crossed_above' || op === 'crossed_below';
}

/**
 * Tells whether an operator compares with a range.
 * @param op Operator.
 * @return True for between and outside.
 */
export function isRange(op: ScreenFilter['op']): boolean {
  return op === 'between' || op === 'outside';
}

/**
 * Builds a valid value column id from a name.
 * @param name Plot, condition or script name.
 * @param taken Ids already used.
 * @return Lowercase id of letters, digits and `_`, unique in `taken`.
 */
export function columnIdFor(name: string, taken: ReadonlySet<string>): string {
  let base = name
    .toLowerCase()
    .replace(/^builtin:|^plugin:[^:]*:/, '')
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
  if (!/^[a-z]/.test(base)) base = `c${base ? `_${base}` : ''}`;
  base = base.slice(0, 28);
  const fixed = new Set<string>(FIXED_COLUMNS);
  let id = base;
  for (let n = 2; taken.has(id) || fixed.has(id); n += 1) {
    id = `${base}_${n}`;
  }
  return id;
}

/**
 * Returns a value column's header label.
 * @param column Column.
 * @param pin Its pin from the last screen, when known.
 * @return The title, else the plot or condition, else the script id.
 */
export function valueLabel(
  column: ScreenColumn,
  pin?: ScreenColumnPin
): string {
  const title = column.title || pin?.title || column.script_id;
  const output = column.plot ?? column.alertcondition;
  return output && output !== title ? `${title} · ${output}` : title;
}

/**
 * Returns every column id of a screen, fixed ones first.
 * @param screen Screen.
 * @return Column ids in display order.
 */
export function columnIds(screen: ScreenInput): string[] {
  return [
    ...FIXED_COLUMNS,
    ...(screen.columns ?? []).map(column => column.column_id),
  ];
}

/**
 * Returns the label of any column of a screen.
 * @param screen Screen.
 * @param id Column id.
 * @param pins Pins of the last screen.
 * @return Label.
 */
export function columnLabel(
  screen: ScreenInput,
  id: string,
  pins: readonly ScreenColumnPin[] = []
): string {
  const fixed = FIXED_LABELS[id];
  if (fixed) return translate(fixed, 'features-other');
  const column = (screen.columns ?? []).find(c => c.column_id === id);
  if (!column) return id;
  return valueLabel(
    column,
    pins.find(pin => pin.column_id === id)
  );
}

/**
 * Sorts rows by a column; missing values go last either way.
 * @param rows Rows in evaluation order.
 * @param column Column id, or null to keep the order.
 * @param descending Whether to sort descending.
 * @return Sorted copy.
 */
export function sortRows(
  rows: readonly ScreenRow[],
  column: string | null,
  descending: boolean
): ScreenRow[] {
  if (!column) return [...rows];
  return [...rows].sort((a, b) => {
    const x = a.values[column] ?? null;
    const y = b.values[column] ?? null;
    if (x === null || y === null) return x === y ? 0 : x === null ? 1 : -1;
    return descending ? y - x : x - y;
  });
}

/** Compact number formatters per locale tag, for volumes. */
const COMPACT_FORMATTERS = new Map<string, Intl.NumberFormat>();

/**
 * Returns the compact number formatter of a locale tag, cached per tag.
 * @param tag BCP-47 tag such as `en-US`.
 * @return Compact formatter.
 */
function compactFormatter(tag: string): Intl.NumberFormat {
  let format = COMPACT_FORMATTERS.get(tag);
  if (!format) {
    format = new Intl.NumberFormat(tag, {
      notation: 'compact',
      maximumFractionDigits: 2,
    });
    COMPACT_FORMATTERS.set(tag, format);
  }
  return format;
}

/**
 * Formats a cell.
 * @param column Column id.
 * @param value Value or null.
 * @param locale BCP-47 tag for compact volumes; defaults to the active
 *     interface locale.
 * @return Display text; an em dash when missing.
 */
export function formatCell(
  column: string,
  value: number | null | undefined,
  locale = getActiveIntlTag()
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  if (PERCENT.has(column)) {
    return `${value > 0 ? '+' : ''}${value.toFixed(2)}%`;
  }
  if (column === 'volume') return compactFormatter(locale).format(value);
  if (column === 'change') {
    return `${value > 0 ? '+' : ''}${formatNumber(value)}`;
  }
  return formatNumber(value);
}

/**
 * Formats a number with precision for its size.
 * @param value Finite number.
 * @return Text.
 */
function formatNumber(value: number): string {
  const size = Math.abs(value);
  const digits = size >= 1000 ? 2 : size >= 1 ? 4 : 6;
  return Number(value.toFixed(digits)).toString();
}

/**
 * Returns the screen a new screener starts with.
 * @param venue Default venue of a venue universe.
 * @return A venue universe with no columns or filters.
 */
export function defaultScreen(venue: Venue): ScreenInput {
  return {
    universe: {kind: 'venue', venue, market_type: null, query: ''},
    columns: [],
    filters: [],
    max_symbols: 500,
    order_by: 'turnover',
    history_bars: 300,
  };
}

/**
 * Builds the value columns of a Pine Screener: one per Pine Screener plot
 * and one per alert condition.
 * @param outputs What the Pine script offers.
 * @param tf Timeframe of the columns.
 * @param inputs Input overrides shared by the columns.
 * @return Columns.
 */
export function pineColumns(
  outputs: ScreenSourceOutputs,
  tf: Timeframe,
  inputs: ScreenColumn['inputs'] = {}
): ScreenColumn[] {
  const taken = new Set<string>();
  const columns: ScreenColumn[] = [];
  for (const plot of outputs.screener_plots) {
    const id = columnIdFor(plot, taken);
    taken.add(id);
    columns.push({
      column_id: id,
      script_id: outputs.script_id,
      version: outputs.version || null,
      inputs,
      tf,
      plot,
      title: plot,
    });
  }
  for (const condition of outputs.alertconditions) {
    const id = columnIdFor(condition, taken);
    taken.add(id);
    columns.push({
      column_id: id,
      script_id: outputs.script_id,
      version: outputs.version || null,
      inputs,
      tf,
      alertcondition: condition,
      title: condition,
    });
  }
  return columns.slice(0, MAX_COLUMNS);
}

/** An earlier filter-script preset (screener settings, version 1). */
interface LegacyPreset {
  /** Name. */
  name?: unknown;
  /** Venue ('' for every venue). */
  venue?: unknown;
  /** Market type. */
  marketType?: unknown;
  /** Bar timeframe. */
  tf?: unknown;
  /** Filter conditions. */
  conditions?: unknown;
  /** Maximum instruments. */
  maxSymbols?: unknown;
}

/**
 * Converts the earlier filter-script presets to setups: each filter
 * becomes a value column (its decision) with an `equal 1` filter. Presets
 * of every venue are skipped, as a venue universe names one venue.
 * @param value Stored presets (untrusted).
 * @return Setup inputs.
 */
export function migratePresets(value: unknown): ScreenerSetupInput[] {
  if (!Array.isArray(value)) return [];
  const setups: ScreenerSetupInput[] = [];
  for (const raw of value as LegacyPreset[]) {
    if (!raw || typeof raw !== 'object') continue;
    const name = typeof raw.name === 'string' ? raw.name.trim() : '';
    if (!name || typeof raw.venue !== 'string' || !raw.venue) continue;
    const conditions = Array.isArray(raw.conditions) ? raw.conditions : [];
    const taken = new Set<string>();
    const columns: ScreenColumn[] = [];
    for (const condition of conditions.slice(0, MAX_COLUMNS)) {
      const scriptId =
        condition && typeof condition === 'object'
          ? (condition as {script_id?: unknown}).script_id
          : null;
      if (typeof scriptId !== 'string' || !scriptId) continue;
      const id = columnIdFor(scriptId, taken);
      taken.add(id);
      const inputs = (condition as {inputs?: unknown}).inputs;
      columns.push({
        column_id: id,
        script_id: scriptId,
        tf: typeof raw.tf === 'string' ? (raw.tf as Timeframe) : '1d',
        inputs:
          inputs && typeof inputs === 'object' && !Array.isArray(inputs)
            ? (inputs as ScreenColumn['inputs'])
            : {},
      });
    }
    setups.push({
      name: name.slice(0, 64),
      screen: {
        universe: {
          kind: 'venue',
          venue: raw.venue as Venue,
          market_type:
            typeof raw.marketType === 'string' && raw.marketType
              ? (raw.marketType as NonNullable<
                  ScreenInput['universe']['market_type']
                >)
              : null,
          query: '',
        },
        columns,
        filters: columns.map(column => ({
          column: column.column_id,
          op: 'equal',
          value: 1,
        })),
        max_symbols:
          typeof raw.maxSymbols === 'number' && raw.maxSymbols >= 1
            ? Math.min(Math.floor(raw.maxSymbols), 10000)
            : 500,
        order_by: 'turnover',
        history_bars: 300,
      },
    });
  }
  return setups;
}

/** Market types offered for a venue universe. */
export const MARKET_TYPES: ReadonlyArray<{
  value: MarketType | '';
  label: string;
}> = [
  {value: '', label: 'All types'},
  {value: 'perp', label: 'Perpetuals'},
  {value: 'spot', label: 'Spot'},
  {value: 'future', label: 'Futures'},
  {value: 'stock', label: 'Stocks'},
  {value: 'etf', label: 'ETFs'},
];

/** The view a screen starts with. */
export const DEFAULT_VIEW: ScreenView = {
  sort_column: null,
  sort_descending: true,
  hidden: [],
  mode: 'standard',
};

/**
 * Returns the cache key of a source's outputs.
 * @param scriptId Script id.
 * @param version Own version, or null.
 * @return Key.
 */
export function outputsKey(scriptId: string, version?: number | null): string {
  return `${scriptId}@${version ?? 0}`;
}

/**
 * Drops filters, hidden columns and the sort that read removed columns.
 * @param screen Screen with its new columns.
 * @param view View.
 * @return Screen and view without references to missing columns.
 */
export function pruned(
  screen: ScreenInput,
  view: ScreenView
): [ScreenInput, ScreenView] {
  const known = new Set(columnIds(screen));
  const filters = (screen.filters ?? []).filter(
    rule =>
      known.has(rule.column) &&
      (rule.against == null || known.has(rule.against))
  );
  return [
    {...screen, filters},
    {
      ...view,
      hidden: (view.hidden ?? []).filter(id => known.has(id)),
      sort_column:
        view.sort_column && known.has(view.sort_column)
          ? view.sort_column
          : null,
    },
  ];
}
