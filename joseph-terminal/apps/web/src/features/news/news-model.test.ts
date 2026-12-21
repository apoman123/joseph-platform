/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the news widget's pure seam: the queryable
 * ticker of an instrument, the header label, repeat removal and the
 * score formatting.
 */

import {describe, expect, it} from 'vitest';
import type {NewsItem} from '@joseph/contracts';
import {
  dedupeRepeats,
  formatScore,
  symbolOf,
  tickerLabel,
  verdictBadge,
} from './news-model';

/**
 * Builds a news article.
 * @param title Headline.
 * @param url Canonical link.
 * @return Article.
 */
function item(title: string, url: string): NewsItem {
  return {title, url, published: '', summary: '', source: 'Test wire'};
}

describe('symbolOf', () => {
  it('returns the venue market id of ticker-shaped instruments', () => {
    expect(symbolOf('nasdaq:stock:AAPL')).toBe('AAPL');
    expect(symbolOf('mock:perp:BTCUSD')).toBe('BTCUSD');
    expect(symbolOf('nyse:etf:BRK.B')).toBe('BRK.B');
  });

  it('rejects symbols the engine news route cannot query', () => {
    // `/` is outside the engine's news pattern.
    expect(symbolOf('nasdaq:stock:AA/PL')).toBeNull();
    expect(symbolOf('treasury:rate:too-long-ticker-name')).toBeNull();
    expect(symbolOf('not an instrument id')).toBeNull();
    expect(symbolOf('')).toBeNull();
  });
});

describe('tickerLabel', () => {
  it('shows the venue market id, falling back to the raw id', () => {
    expect(tickerLabel('binance:spot:BTCUSDT')).toBe('BTCUSDT');
    expect(tickerLabel('garbage')).toBe('garbage');
  });
});

describe('dedupeRepeats', () => {
  it('keeps the first article of each link and the provider order', () => {
    const first = item('Markets rally', 'https://e.test/a');
    const second = item('Markets rally (updated)', 'https://e.test/a');
    const third = item('Oil falls', 'https://e.test/b');
    expect(dedupeRepeats([first, second, third])).toEqual([first, third]);
  });

  it('deduplicates linkless articles by headline and drops blanks', () => {
    const headed = item('Same headline', '');
    const repeat = item('Same headline', '');
    const blank = item('', '');
    expect(dedupeRepeats([headed, repeat, blank])).toEqual([headed]);
  });
});

describe('formatScore', () => {
  it('formats the score with a leading sign and two decimals', () => {
    expect(formatScore(0.456)).toBe('+0.46');
    expect(formatScore(-0.3)).toBe('−0.30');
    expect(formatScore(0)).toBe('+0.00');
  });
});

describe('verdictBadge', () => {
  it('maps verdict labels to their tone badge', () => {
    expect(verdictBadge('Strongly Bullish')).toBe('j-badge--bid');
    expect(verdictBadge('Bullish')).toBe('j-badge--bid');
    expect(verdictBadge('Strongly Bearish')).toBe('j-badge--ask');
    expect(verdictBadge('Bearish')).toBe('j-badge--ask');
    expect(verdictBadge('Neutral')).toBe('j-badge--muted');
  });
});
