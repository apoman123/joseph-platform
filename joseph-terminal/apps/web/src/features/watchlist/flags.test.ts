/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of the watchlist flags: the symbol key of an
 * instrument id, the defensive read of stored flags, the palette
 * lookup and the set/clear edit.
 */

import {describe, expect, it} from 'vitest';
import {FLAG_COLORS, flagOf, normalizeFlags, symbolOf, withFlag} from './flags';

describe('watchlist flags', () => {
  it('keys flags by the symbol of the instrument id', () => {
    expect(symbolOf('binance:perp:BTCUSDT')).toBe('BTCUSDT');
    expect(symbolOf('nyse:stock:BRK.B')).toBe('BRK.B');
    expect(symbolOf('hyperliquid:perp:xyz/TSLA')).toBe('xyz/TSLA');
    expect(symbolOf('no-colons')).toBe('no-colons');
  });

  it('offers seven colours', () => {
    expect(FLAG_COLORS).toHaveLength(7);
    expect(new Set(FLAG_COLORS.map(entry => entry.id)).size).toBe(7);
  });

  it('reads stored flags defensively', () => {
    expect(normalizeFlags(undefined)).toEqual({});
    expect(normalizeFlags('nonsense')).toEqual({});
    expect(normalizeFlags(['x'])).toEqual({});
    expect(
      normalizeFlags({BTCUSD: 0, BAD: 99, NEG: -1, FRAC: 1.5, STR: '2'})
    ).toEqual({BTCUSD: 0});
  });

  it('looks a flag up and sets or clears it without mutation', () => {
    const flags = {BTCUSD: 2};
    expect(flagOf(flags, 'BTCUSD')).toBe(2);
    expect(flagOf(flags, 'ETHUSD')).toBeNull();
    expect(flagOf({BTCUSD: 99}, 'BTCUSD')).toBeNull();
    const set = withFlag(flags, 'ETHUSD', 4);
    expect(set).toEqual({BTCUSD: 2, ETHUSD: 4});
    expect(flags).toEqual({BTCUSD: 2});
    expect(withFlag(set, 'BTCUSD', null)).toEqual({ETHUSD: 4});
  });
});
