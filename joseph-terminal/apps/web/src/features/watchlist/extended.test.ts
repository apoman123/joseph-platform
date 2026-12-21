/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of the watchlist extended-hours seam: which rows
 * carry US tickers, which session the badge shows per market state, and
 * how the loader collapses duplicates and keeps refusals per symbol.
 */

import type {ExtendedHoursQuote} from '@joseph/contracts';
import {describe, expect, it, vi} from 'vitest';
import type {WebFeatureContext} from '../../shell/react-bindings';
import {displayOf, loadExtendedHours, usSymbolOf} from './extended';

/**
 * Builds a quote with prints in every session block.
 * @param marketState Session state the engine derived.
 * @param overrides Fields to replace.
 * @return The quote.
 */
function quote(
  marketState: ExtendedHoursQuote['market_state'],
  overrides: Partial<ExtendedHoursQuote> = {}
): ExtendedHoursQuote {
  return {
    symbol: 'AAPL',
    currency: 'USD',
    exchange: null,
    market_state: marketState,
    previous_close: 230,
    pre_market: {
      price: 231.5,
      as_of_utc: '2026-12-21 12:00 UTC',
      change_vs_previous_close_pct: 0.65,
      reference_close: 230,
    },
    regular: {
      price: 232.25,
      as_of_utc: '2026-12-21 14:30 UTC',
      change_pct: 0.98,
    },
    post_market: {
      price: 231.75,
      as_of_utc: '2026-12-21 21:19 UTC',
      change_vs_regular_close_pct: -0.22,
    },
    source: 'alpaca',
    ...overrides,
  };
}

/**
 * Builds a context whose market client serves (or omits) the route.
 * @param read Route implementation, or undefined without the route.
 * @return Minimal feature context.
 */
function contextWith(
  read: ((symbol: string) => Promise<ExtendedHoursQuote>) | undefined
): WebFeatureContext {
  return {
    clients: {market: read ? {getExtendedHours: read} : {}},
  } as unknown as WebFeatureContext;
}

describe('watchlist extended hours', () => {
  it('picks the US tickers of the stock and ETF rows only', () => {
    expect(usSymbolOf('nasdaq:stock:AAPL')).toBe('AAPL');
    expect(usSymbolOf('nyse:etf:SPY')).toBe('SPY');
    expect(usSymbolOf('cboe:stock:BRK-B')).toBe('BRK-B');
    expect(usSymbolOf('binance:perp:BTCUSDT')).toBeNull();
    expect(usSymbolOf('twse:stock:2330')).toBeNull();
    expect(usSymbolOf('nasdaq:stock:')).toBeNull();
    expect(usSymbolOf('nasdaq:stock:toolongsymbol')).toBeNull();
  });

  it('shows the session the market state names', () => {
    expect(displayOf(quote('PRE'))).toEqual({
      price: 231.5,
      changePct: 0.65,
      reference: 'previous close',
      asOfUtc: '2026-12-21 12:00 UTC',
    });
    expect(displayOf(quote('POST'))?.reference).toBe('regular close');
    expect(displayOf(quote('POST'))?.changePct).toBe(-0.22);
    expect(displayOf(quote('REGULAR'))?.changePct).toBe(0.98);
    expect(displayOf(quote('CLOSED'))?.price).toBe(232.25);
    // A session without a print shows nothing.
    expect(displayOf(quote('PRE', {pre_market: null}))).toBeNull();
    expect(displayOf(quote('REGULAR', {regular: null}))).toBeNull();
  });

  it('loads one quote per symbol and keeps refusals per symbol', async () => {
    const read = vi.fn(async (symbol: string) => {
      if (symbol === 'BAD') {
        throw new Error('VENUE_UNAVAILABLE: no US market');
      }
      return quote('PRE', {symbol});
    });
    const map = await loadExtendedHours(contextWith(read), [
      'AAPL',
      'AAPL',
      'BAD',
    ]);
    expect(read).toHaveBeenCalledTimes(2);
    const aapl = map.AAPL;
    expect(aapl && !('error' in aapl) ? aapl.symbol : '').toBe('AAPL');
    const bad = map.BAD;
    expect(bad && 'error' in bad ? bad.error : '').toMatch(/no US market/);
  });

  it('reads nothing without the route or without symbols', async () => {
    expect(await loadExtendedHours(contextWith(undefined), ['AAPL'])).toEqual(
      {}
    );
    const read = vi.fn();
    expect(await loadExtendedHours(contextWith(read), [])).toEqual({});
    expect(read).not.toHaveBeenCalled();
  });
});
