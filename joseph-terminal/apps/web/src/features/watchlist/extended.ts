/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The extended-hours seam of the watchlist (pure): which
 * rows carry US sessions and how their pre-market, regular and
 * post-market prices load from `GET /v1/quotes/extended-hours`. A client
 * without the route, or a row outside the US venues, simply gets nothing.
 */

import type {ExtendedHoursQuote} from '@joseph/contracts';
import type {WebFeatureContext} from '../../shell/react-bindings';

/** The venues whose stock and ETF rows carry US extended hours. */
const US_VENUES: readonly string[] = ['nasdaq', 'nyse', 'cboe'];

/** The market types the extended-hours route covers. */
const US_MARKET_TYPES: readonly string[] = ['stock', 'etf'];

/**
 * The route's ticker pattern: a letter, then up to nine of `. _ -` and
 * alphanumerics.
 */
const US_SYMBOL_PATTERN = /^[A-Za-z][A-Za-z0-9._-]{0,9}$/;

/**
 * Returns the US ticker of an instrument id, when its venue and market
 * type carry extended hours.
 * @param instrumentId Canonical instrument id.
 * @return The symbol, or null for a non-US row or an unusable symbol.
 */
export function usSymbolOf(instrumentId: string): string | null {
  const parts = instrumentId.split(':');
  const venue = parts[0] ?? '';
  const marketType = parts[1] ?? '';
  if (!US_VENUES.includes(venue) || !US_MARKET_TYPES.includes(marketType)) {
    return null;
  }
  const symbol = parts.slice(2).join(':');
  return US_SYMBOL_PATTERN.test(symbol) ? symbol : null;
}

/** Extended-hours quote, or the error of its request, per symbol. */
export type ExtendedHoursMap = Record<
  string,
  ExtendedHoursQuote | {error: string}
>;

/**
 * Loads the extended-hours quotes of the symbols.
 * @param ctx Feature context.
 * @param symbols US tickers; duplicates collapse into one request.
 * @return Quote or error per symbol; empty without symbols or a client
 *     that does not serve the route.
 */
export async function loadExtendedHours(
  ctx: WebFeatureContext,
  symbols: readonly string[]
): Promise<ExtendedHoursMap> {
  const map: ExtendedHoursMap = {};
  const read = ctx.clients.market.getExtendedHours;
  const unique = [...new Set(symbols)];
  if (!read || unique.length === 0) return map;
  const settled = await Promise.allSettled(
    unique.map(symbol => read.call(ctx.clients.market, symbol))
  );
  settled.forEach((result, index) => {
    const symbol = unique[index];
    if (!symbol) return;
    map[symbol] =
      result.status === 'fulfilled'
        ? result.value
        : {
            error:
              result.reason instanceof Error
                ? result.reason.message
                : 'Unavailable',
          };
  });
  return map;
}

/** The session a market state shows, as the row badge renders it. */
export interface ExtendedHoursDisplay {
  /** Session price to show. */
  price: number;
  /** Change against the session's reference, in percent, or null. */
  changePct: number | null;
  /** What the change compares against, for the tooltip. */
  reference: string;
  /** The price's timestamp text, or null. */
  asOfUtc: string | null;
}

/**
 * Picks the session the market state names and the values the badge shows.
 * @param quote Extended-hours quote.
 * @return The display values; PRE shows the pre-market price against the
 *     previous close, POST the post-market price against the regular
 *     close, REGULAR and CLOSED the regular price against the previous
 *     close. Null when the session has no price to show.
 */
export function displayOf(
  quote: ExtendedHoursQuote
): ExtendedHoursDisplay | null {
  if (quote.market_state === 'PRE') {
    const block = quote.pre_market;
    if (!block || block.price === null) return null;
    return {
      price: block.price,
      changePct: block.change_vs_previous_close_pct,
      reference: 'previous close',
      asOfUtc: block.as_of_utc,
    };
  }
  if (quote.market_state === 'POST') {
    const block = quote.post_market;
    if (!block || block.price === null) return null;
    return {
      price: block.price,
      changePct: block.change_vs_regular_close_pct,
      reference: 'regular close',
      asOfUtc: block.as_of_utc,
    };
  }
  const block = quote.regular;
  if (!block || block.price === null) return null;
  return {
    price: block.price,
    changePct: block.change_pct,
    reference: 'previous close',
    asOfUtc: block.as_of_utc,
  };
}
