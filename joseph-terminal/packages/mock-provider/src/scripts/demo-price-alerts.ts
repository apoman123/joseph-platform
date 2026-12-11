/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO mirror of the market engine's alert trigger rules
 * (`joseph/scripts/alert_triggers.py`): quick price conditions, their
 * summaries and message placeholders. A crossing needs the source to come
 * from the other side of the level; a touch that leaves on the same side
 * is not a crossing.
 */

import type {Candle, PriceCondition} from '@joseph/contracts';

/** Operator wording of condition summaries, as the engine words them. */
const OPERATOR_WORDS: Readonly<Record<PriceCondition['operator'], string>> = {
  crossing: 'crossing',
  crossing_up: 'crossing up',
  crossing_down: 'crossing down',
  greater_than: 'greater than',
  less_than: 'less than',
};

/** Source wording of condition summaries, as the engine words them. */
const SOURCE_WORDS: Readonly<
  Record<NonNullable<PriceCondition['source']>, string>
> = {
  close: 'Price',
  open: 'Open',
  high: 'High',
  low: 'Low',
  hl2: 'HL2',
  hlc3: 'HLC3',
  ohlc4: 'OHLC4',
};

/**
 * Removes trailing fractional zeros from a decimal string (`100.50` →
 * `100.5`, `100.0` → `100`), like the engine's `format_decimal`.
 * @param value Decimal string.
 * @return Normalized decimal string.
 */
export function normalizeDecimal(value: string): string {
  if (!value.includes('.')) return value.replace(/^-0$/, '0');
  const trimmed = value.replace(/0+$/, '').replace(/\.$/, '');
  return trimmed === '-0' ? '0' : trimmed;
}

/**
 * Describes a price condition, for example `Price crossing up 100`.
 * @param price Price condition.
 * @return One-line summary.
 */
export function priceSummary(price: PriceCondition): string {
  const source = SOURCE_WORDS[price.source ?? 'close'];
  return `${source} ${OPERATOR_WORDS[price.operator]} ${normalizeDecimal(price.value)}`;
}

/**
 * Returns a candle's price source value.
 * @param source Price source.
 * @param candle Candle.
 * @return Source value.
 */
export function sourceValue(
  source: PriceCondition['source'],
  candle: Candle
): number {
  const open = Number(candle.open);
  const high = Number(candle.high);
  const low = Number(candle.low);
  const close = Number(candle.close);
  switch (source ?? 'close') {
    case 'open':
      return open;
    case 'high':
      return high;
    case 'low':
      return low;
    case 'hl2':
      return (high + low) / 2;
    case 'hlc3':
      return (high + low + close) / 3;
    case 'ohlc4':
      return (open + high + low + close) / 4;
    default:
      return close;
  }
}

/** Memory of one price condition between values. */
export class PriceWatch {
  /** -1 strictly below the level, 1 strictly above, 0 before either. */
  private side = 0;

  /**
   * Feeds the source's next value.
   * @param operator Price operator.
   * @param value Source value.
   * @param level Condition level.
   * @return Whether the condition holds for this value.
   */
  observe(
    operator: PriceCondition['operator'],
    value: number,
    level: number
  ): boolean {
    const previous = this.side;
    if (value > level) this.side = 1;
    else if (value < level) this.side = -1;
    const up = previous === -1 && this.side === 1;
    const down = previous === 1 && this.side === -1;
    switch (operator) {
      case 'greater_than':
        return value > level;
      case 'less_than':
        return value < level;
      case 'crossing_up':
        return up;
      case 'crossing_down':
        return down;
      default:
        return up || down;
    }
  }
}

/**
 * Formats epoch milliseconds as the engine's `{{time}}` does.
 * @param timeMs UTC epoch milliseconds.
 * @return `YYYY-MM-DDTHH:MM:SSZ`.
 */
function isoUtc(timeMs: number): string {
  return new Date(Math.floor(timeMs / 1000) * 1000)
    .toISOString()
    .replace('.000Z', 'Z');
}

/**
 * Fills a message's `{{name}}` placeholders; unknown ones stay as written.
 * @param template Message with placeholders.
 * @param instrumentId Canonical instrument id.
 * @param tf Timeframe token.
 * @param candle Evaluated bar.
 * @param nowMs Fire time.
 * @return The message.
 */
export function renderMessage(
  template: string,
  instrumentId: string,
  tf: string,
  candle: Candle,
  nowMs: number
): string {
  const [venue = '', , symbol = ''] = instrumentId.split(':');
  const values: Record<string, string> = {
    ticker: symbol,
    exchange: venue.toUpperCase(),
    interval: tf,
    open: normalizeDecimal(candle.open),
    high: normalizeDecimal(candle.high),
    low: normalizeDecimal(candle.low),
    close: normalizeDecimal(candle.close),
    volume: normalizeDecimal(candle.base_volume),
    time: isoUtc(candle.start_ms),
    timenow: isoUtc(nowMs),
  };
  return template.replace(
    /\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*\}\}/g,
    (match: string, name: string) => values[name] ?? match
  );
}
