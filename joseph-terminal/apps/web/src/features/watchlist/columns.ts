/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Watchlist columns and sorting (pure). Values come from the
 * market engine's snapshots; a missing value sorts last and shows a dash.
 */

import type {MarketSnapshot} from '@joseph/contracts';

/**
 * Column ids: `chg` is the 24h change in price, `change` the 24h change in
 * percent, `volume` the 24h base volume and `oi` open interest.
 */
export type WatchColumn =
  | 'last'
  | 'chg'
  | 'change'
  | 'volume'
  | 'mark'
  | 'turnover'
  | 'spread'
  | 'funding'
  | 'oi'
  | 'data';

/** Sortable keys: columns plus the instrument name. */
export type WatchSortKey = WatchColumn | 'symbol';

/** Sort state; where it is nullable, `null` keeps the user's manual order. */
export interface WatchSort {
  /** Column or instrument name to sort by. */
  key: WatchSortKey;
  /** Direction. */
  dir: 'asc' | 'desc';
}

/** View preferences of the watchlist. */
export interface WatchlistPrefs {
  /** Visible columns. */
  columns: readonly WatchColumn[];
  /** Sort, or `null` for the user's manual order. */
  sort: WatchSort | null;
  /** Row source: the user's list or the engine's qualified perpetuals. */
  source: 'mine' | 'qualified';
}

/** Column metadata in display order. */
export const WATCH_COLUMNS: ReadonlyArray<{
  id: WatchColumn;
  label: string;
  title: string;
}> = [
  {id: 'last', label: 'Last', title: 'Last traded price'},
  {id: 'chg', label: 'Chg', title: 'Price change over 24 hours'},
  {id: 'change', label: 'Chg%', title: 'Percent change over 24 hours'},
  {id: 'volume', label: 'Vol', title: '24h volume in the base asset'},
  {id: 'mark', label: 'Mark', title: 'Mark price'},
  {id: 'turnover', label: 'Turnover', title: '24h quote turnover'},
  {id: 'spread', label: 'Spread', title: 'Best bid/ask spread'},
  {id: 'funding', label: 'Fund 8h', title: 'Funding normalized to 8 hours'},
  {id: 'oi', label: 'OI', title: 'Open interest'},
  {id: 'data', label: 'Data', title: 'Data provenance and freshness'},
];

/** Columns shown by default: last price, change, change % and volume. */
export const DEFAULT_COLUMNS: readonly WatchColumn[] = [
  'last',
  'chg',
  'change',
  'volume',
];

/**
 * Derives the 24h change in price from the last price and the percent
 * change (display only): `last * pct / (100 + pct)`.
 * @param last Last price (decimal string), or null.
 * @param pct 24h change in percent (decimal string), or null.
 * @return Signed change with the last price's decimals, or null when either
 *     value is missing or the result is not finite.
 */
export function absoluteChange(
  last: string | null | undefined,
  pct: string | null | undefined
): string | null {
  if (last == null || pct == null) return null;
  const price = Number(last);
  const percent = Number(pct);
  const change = (price * percent) / (100 + percent);
  if (!Number.isFinite(change)) return null;
  const decimals = Math.min(8, last.split('.')[1]?.length ?? 0);
  const text = change.toFixed(decimals);
  return change > 0 ? `+${text}` : text;
}

/**
 * Formats a quantity compactly (`1.2K`, `3.4M`, `5.6B`) for display.
 * @param value Decimal string, or null.
 * @return Compact text, or `—` when missing.
 */
export function formatCompactNumber(value: string | null | undefined): string {
  if (value == null) return '—';
  const number = Number(value);
  if (!Number.isFinite(number)) return '—';
  const size = Math.abs(number);
  for (const [unit, scale] of [
    ['B', 1e9],
    ['M', 1e6],
    ['K', 1e3],
  ] as const) {
    if (size >= scale) return `${(number / scale).toFixed(1)}${unit}`;
  }
  return number.toFixed(size >= 100 ? 0 : 2);
}

/**
 * Keeps only known column ids, in display order.
 * @param value Stored value (untrusted).
 * @return Columns, or the defaults when nothing valid remains.
 */
export function normalizeColumns(value: unknown): WatchColumn[] {
  if (!Array.isArray(value)) return [...DEFAULT_COLUMNS];
  const wanted = new Set(value);
  const columns = WATCH_COLUMNS.map(c => c.id).filter(id => wanted.has(id));
  return columns.length > 0 ? columns : [...DEFAULT_COLUMNS];
}

/**
 * Returns the numeric sort value of a snapshot column.
 * @param snapshot Snapshot, or null when unavailable.
 * @param key Column.
 * @return Number (the `data` column is 1 when stale, else 0), or null when
 *     the value is missing or not a finite number.
 */
export function sortValue(
  snapshot: MarketSnapshot | null,
  key: WatchColumn
): number | null {
  if (!snapshot) return null;
  const raw: string | null | undefined = {
    last: snapshot.last,
    chg: absoluteChange(snapshot.last, snapshot.change_24h_pct),
    change: snapshot.change_24h_pct,
    volume: snapshot.volume_24h_base,
    mark: snapshot.mark,
    turnover: snapshot.turnover_24h_quote,
    spread: snapshot.spread_pct,
    funding: snapshot.funding?.normalized_8h_pct,
    oi: snapshot.open_interest?.notional_usd,
    data: snapshot.stale ? '1' : '0',
  }[key];
  if (raw == null) return null;
  const value = Number(raw);
  return Number.isFinite(value) ? value : null;
}

/**
 * Cycles a header click: descending, ascending, then manual order. The
 * instrument name starts ascending instead.
 * @param current Current sort, or null for manual order.
 * @param key Clicked key.
 * @return Next sort; null returns to the manual order.
 */
export function nextSort(
  current: WatchSort | null,
  key: WatchSortKey
): WatchSort | null {
  if (!current || current.key !== key) {
    return {key, dir: key === 'symbol' ? 'asc' : 'desc'};
  }
  if (current.dir === (key === 'symbol' ? 'asc' : 'desc')) {
    return {key, dir: key === 'symbol' ? 'desc' : 'asc'};
  }
  return null;
}

/**
 * Sorts instrument ids for display; missing values always sort last.
 * @param ids Instrument ids in manual order.
 * @param sort Sort state.
 * @param snapshots Snapshot per id (null when unavailable).
 * @return Sorted copy (the manual order when `sort` is null).
 */
export function sortRows(
  ids: readonly string[],
  sort: WatchSort | null,
  snapshots: Readonly<Record<string, MarketSnapshot | null>>
): string[] {
  if (!sort) return [...ids];
  const factor = sort.dir === 'asc' ? 1 : -1;
  return [...ids].sort((a, b) => {
    if (sort.key === 'symbol') return factor * a.localeCompare(b);
    const va = sortValue(snapshots[a] ?? null, sort.key);
    const vb = sortValue(snapshots[b] ?? null, sort.key);
    if (va === null && vb === null) return 0;
    if (va === null) return 1;
    if (vb === null) return -1;
    return factor * (va - vb);
  });
}
