/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO screener arithmetic: the market engine's
 * `joseph/screening/measure.py` step for step (fixed metric columns from
 * daily bars, column series and filters), so a DEMO screen keeps and
 * orders rows as the engine does.
 */

/** Values kept per column (a cross 20 bars back, its previous bar, one more). */
export const KEEP = 22;

/** One day in milliseconds. */
export const DAY_MS = 86_400_000;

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

/** A fixed metric column id. */
export type FixedColumn = (typeof FIXED_COLUMNS)[number];

/** Performance columns measured back a number of calendar months. */
const MONTHS: ReadonlyArray<readonly [FixedColumn, number]> = [
  ['perf_1m', 1],
  ['perf_3m', 3],
  ['perf_6m', 6],
  ['perf_1y', 12],
];

/** A column's recent values, oldest first. */
export interface Series {
  /** Values of the last bars; null where missing. */
  values: ReadonlyArray<number | null>;
  /** Whether the last value belongs to a bar still forming. */
  forming: boolean;
}

/** A daily bar as the fixed columns read it. */
export interface MeasureBar {
  /** Bar start, UTC epoch ms. */
  time_ms: number;
  /** Close. */
  close: number | null;
  /** Base volume. */
  volume: number | null;
  /** Whether the bar has closed. */
  is_final: boolean;
}

/**
 * Returns the latest value of a series.
 * @param series Series.
 * @return Last value, or null.
 */
export function latest(series: Series): number | null {
  return series.values.length
    ? (series.values[series.values.length - 1] ?? null)
    : null;
}

/**
 * Keeps a finite number.
 * @param value Number or null.
 * @return The number, or null when missing or not finite.
 */
function finite(value: number | null | undefined): number | null {
  return value === null || value === undefined || !Number.isFinite(value)
    ? null
    : value;
}

/**
 * Returns the change from `then` to `now` in percent.
 * @param now Latest value.
 * @param then Earlier value.
 * @return `(now - then) / then * 100`, or null.
 */
function pct(now: number | null, then: number | null): number | null {
  if (now === null || then === null || then === 0) return null;
  return finite(((now - then) / then) * 100);
}

/**
 * Converts days since 1970-01-01 to a proleptic Gregorian date.
 * @param days Days since the epoch.
 * @return Year, month (1-12) and day.
 */
function civil(days: number): [number, number, number] {
  const z = days + 719_468;
  const era = Math.floor(z / 146_097);
  const doe = z - era * 146_097;
  const yoe = Math.floor(
    (doe -
      Math.floor(doe / 1460) +
      Math.floor(doe / 36_524) -
      Math.floor(doe / 146_096)) /
      365
  );
  const y = yoe + era * 400;
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const m = mp < 10 ? mp + 3 : mp - 9;
  return [m <= 2 ? y + 1 : y, m, d];
}

/**
 * Converts a proleptic Gregorian date to days since 1970-01-01.
 * @param year Year.
 * @param month Month, 1-12.
 * @param day Day of the month.
 * @return Days since the epoch.
 */
function daysOf(year: number, month: number, day: number): number {
  const y = month <= 2 ? year - 1 : year;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const mp = month > 2 ? month - 3 : month + 9;
  const doy = Math.floor((153 * mp + 2) / 5) + day - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146_097 + doe - 719_468;
}

/**
 * Returns the number of days of a month.
 * @param year Year.
 * @param month Month, 1-12.
 * @return 28 to 31.
 */
function monthDays(year: number, month: number): number {
  return month === 12
    ? daysOf(year + 1, 1, 1) - daysOf(year, 12, 1)
    : daysOf(year, month + 1, 1) - daysOf(year, month, 1);
}

/**
 * Moves a UTC time back whole calendar months, clamping the day.
 * @param timeMs UTC epoch ms.
 * @param months Months back.
 * @return The earlier time.
 */
export function monthsBack(timeMs: number, months: number): number {
  const days = Math.floor(timeMs / DAY_MS);
  const ofDay = timeMs - days * DAY_MS;
  const [year, month, day] = civil(days);
  const index = year * 12 + (month - 1) - months;
  const targetYear = Math.floor(index / 12);
  const targetMonth = index - targetYear * 12 + 1;
  const targetDay = Math.min(day, monthDays(targetYear, targetMonth));
  return daysOf(targetYear, targetMonth, targetDay) * DAY_MS + ofDay;
}

/**
 * Returns the start of a UTC time's year.
 * @param timeMs UTC epoch ms.
 * @return January 1, 00:00 UTC of that year.
 */
export function yearStart(timeMs: number): number {
  const [year] = civil(Math.floor(timeMs / DAY_MS));
  return daysOf(year, 1, 1) * DAY_MS;
}

/**
 * Returns the close of the last bar starting at or before a time.
 * @param starts Bar starts, ascending.
 * @param closes Bar closes.
 * @param target Time.
 * @return That close, or null when no bar starts that early.
 */
function reference(
  starts: readonly number[],
  closes: ReadonlyArray<number | null>,
  target: number
): number | null {
  let low = 0;
  let high = starts.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if ((starts[mid] ?? 0) <= target) low = mid + 1;
    else high = mid;
  }
  return low > 0 ? (closes[low - 1] ?? null) : null;
}

/**
 * Measures the fixed columns from daily bars over the last `KEEP` bars.
 * @param bars Daily bars, oldest first; the last may be forming.
 * @return Series of every fixed column.
 */
export function fixedSeries(
  bars: readonly MeasureBar[]
): Record<FixedColumn, Series> {
  const starts = bars.map(bar => bar.time_ms);
  const closes = bars.map(bar => finite(bar.close));
  const volumes = bars.map(bar => finite(bar.volume));
  const first = Math.max(0, bars.length - KEEP);
  const forming = bars.length > 0 && bars[bars.length - 1]?.is_final === false;
  const columns: Record<FixedColumn, Array<number | null>> = {
    price: [],
    change: [],
    change_pct: [],
    volume: [],
    perf_1w: [],
    perf_1m: [],
    perf_3m: [],
    perf_6m: [],
    perf_ytd: [],
    perf_1y: [],
  };
  for (let index = first; index < bars.length; index += 1) {
    const close = closes[index] ?? null;
    const previous = index > 0 ? (closes[index - 1] ?? null) : null;
    const start = starts[index] ?? 0;
    columns.price.push(close);
    columns.change.push(
      close === null || previous === null ? null : finite(close - previous)
    );
    columns.change_pct.push(pct(close, previous));
    columns.volume.push(volumes[index] ?? null);
    columns.perf_1w.push(
      pct(close, reference(starts, closes, start - 7 * DAY_MS))
    );
    for (const [column, months] of MONTHS) {
      columns[column].push(
        pct(close, reference(starts, closes, monthsBack(start, months)))
      );
    }
    columns.perf_ytd.push(
      pct(close, reference(starts, closes, yearStart(start) - 1))
    );
  }
  /**
   * Wraps one column's values.
   * @param column Column id.
   * @return Its series.
   */
  const of = (column: FixedColumn): Series => ({
    values: columns[column],
    forming,
  });
  return {
    price: of('price'),
    change: of('change'),
    change_pct: of('change_pct'),
    volume: of('volume'),
    perf_1w: of('perf_1w'),
    perf_1m: of('perf_1m'),
    perf_3m: of('perf_3m'),
    perf_6m: of('perf_6m'),
    perf_ytd: of('perf_ytd'),
    perf_1y: of('perf_1y'),
  };
}

/**
 * Keeps the last values of a plot.
 * @param values Plot values, oldest first.
 * @param forming Whether the run's last bar is forming.
 * @return The last `KEEP` values.
 */
export function plotSeries(
  values: ReadonlyArray<number | null>,
  forming: boolean
): Series {
  return {values: values.slice(-KEEP).map(v => finite(v)), forming};
}

/**
 * Reads an alert condition as 1 on bars where it fired, else 0.
 * @param starts Bar starts, oldest first.
 * @param fired Starts of the bars where it fired.
 * @param forming Whether the last bar is forming.
 * @return The values of the last `KEEP` bars.
 */
export function alertSeries(
  starts: readonly number[],
  fired: ReadonlySet<number>,
  forming: boolean
): Series {
  return {
    values: starts.slice(-KEEP).map(start => (fired.has(start) ? 1 : 0)),
    forming,
  };
}

/**
 * Returns a series' values, without a forming bar when asked.
 * @param series Series.
 * @param closed Whether to leave out a forming last bar.
 * @return Values, oldest first.
 */
function trimmed(
  series: Series,
  closed: boolean
): ReadonlyArray<number | null> {
  return closed && series.forming ? series.values.slice(0, -1) : series.values;
}

/**
 * Returns the value `offset` bars before the latest.
 * @param values Values, oldest first.
 * @param offset Bars back; 0 is the latest.
 * @return The value, or null when the series is shorter.
 */
function back(values: ReadonlyArray<number | null>, offset: number) {
  return offset < values.length
    ? (values[values.length - 1 - offset] ?? null)
    : null;
}

/** One filter as `passes` reads it. */
export interface FilterRule {
  /** Operator. */
  op: string;
  /** Number to compare with, or the lower bound of a range. */
  value?: number | null;
  /** Upper bound of `between` and `outside`. */
  value2?: number | null;
  /** Bars a cross may be found on. */
  within?: number;
  /** Whether forming bars are left out. */
  closed?: boolean;
}

/**
 * Evaluates one filter like the engine.
 * @param rule Operator, bounds, lookback and closed-bars flag.
 * @param left The filtered column's series, or null.
 * @param right The other column's series when comparing two columns.
 * @return Whether the row passes.
 */
export function passes(
  rule: FilterRule,
  left: Series | null,
  right: Series | null
): boolean {
  if (!left) return false;
  const closed = rule.closed ?? false;
  const value = rule.value ?? null;
  const value2 = rule.value2 ?? null;
  const mine = trimmed(left, closed);
  const theirs = right ? trimmed(right, closed) : null;
  /**
   * Returns the other side on a bar.
   * @param offset Bars back.
   * @return Other column's value there, or `value`.
   */
  const other = (offset: number): number | null =>
    theirs ? back(theirs, offset) : value;
  if (rule.op === 'crossed_above' || rule.op === 'crossed_below') {
    for (let offset = 0; offset < (rule.within ?? 1); offset += 1) {
      const a = back(mine, offset);
      const b = other(offset);
      const p = back(mine, offset + 1);
      const q = other(offset + 1);
      if (a === null || b === null || p === null || q === null) continue;
      if (rule.op === 'crossed_above' && a > b && p <= q) return true;
      if (rule.op === 'crossed_below' && a < b && p >= q) return true;
    }
    return false;
  }
  const now = back(mine, 0);
  if (now === null) return false;
  if (rule.op === 'between') {
    return value !== null && value2 !== null && value <= now && now <= value2;
  }
  if (rule.op === 'outside') {
    return value !== null && value2 !== null && (now < value || now > value2);
  }
  const target = other(0);
  if (target === null) return false;
  switch (rule.op) {
    case 'above':
      return now > target;
    case 'below':
      return now < target;
    case 'at_least':
      return now >= target;
    case 'at_most':
      return now <= target;
    case 'equal':
      return now === target;
    default:
      return now !== target;
  }
}
