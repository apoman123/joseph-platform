/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the order-flow widget's pure seam: the depth
 * ladder's rows and running totals, the spread and mid readout, the
 * merge rule for streamed and polled books, the feed status, the header
 * labels and the no-book refusal.
 */

import {describe, expect, it} from 'vitest';
import type {OrderBook} from '@joseph/contracts';
import {
  buildLadder,
  feedStatus,
  mergeBook,
  NO_BOOK_MESSAGE,
  refusalText,
  spreadAndMid,
  statusBadge,
  statusLabel,
  symbolLabel,
  venueLabel,
} from './order-flow-model';

/**
 * Builds an order book.
 * @param overrides Fields replacing the defaults.
 * @return Order book.
 */
function book(overrides: Partial<OrderBook> = {}): OrderBook {
  return {
    instrument_id: 'binance:spot:BTCUSDT',
    venue_sequence: 7,
    snapshot_ts_ms: 1_000,
    received_at_ms: 1_000,
    bids: [
      ['100', '2'],
      ['99', '3'],
    ],
    asks: [
      ['101', '1'],
      ['102', '4'],
    ],
    depth: 2,
    stale: false,
    source: 'test.ws',
    checksum_verified: null,
    ...overrides,
  };
}

describe('buildLadder', () => {
  it('orders both sides best-price first with a running total per side', () => {
    // The venue sent the sides in mixed order; the ladder sorts them.
    const ladder = buildLadder(
      book({
        bids: [
          ['99', '3'],
          ['100', '2'],
        ],
        asks: [
          ['102', '4'],
          ['101', '1'],
        ],
      })
    );
    expect(ladder.asks.map(row => row.price)).toEqual(['101', '102']);
    expect(ladder.bids.map(row => row.price)).toEqual(['100', '99']);
    // Totals accumulate from the best price inward.
    expect(ladder.asks.map(row => row.cumulative)).toEqual(['1', '5']);
    expect(ladder.bids.map(row => row.cumulative)).toEqual(['2', '5']);
    expect(ladder.asks.map(row => row.side)).toEqual(['ask', 'ask']);
    expect(ladder.bids.map(row => row.size)).toEqual(['2', '3']);
  });

  it('scales the depth bars by the deepest total of either side', () => {
    const ladder = buildLadder(book());
    // Deepest total: 5 on both sides.
    expect(ladder.asks.map(row => row.barPercent)).toEqual([20, 100]);
    expect(ladder.bids.map(row => row.barPercent)).toEqual([40, 100]);
  });

  it('skips levels the contract decimal cannot parse', () => {
    const ladder = buildLadder(
      book({
        asks: [
          ['101', '1'],
          ['oops', '2'],
          ['103', '5'],
        ],
      })
    );
    expect(ladder.asks.map(row => row.price)).toEqual(['101', '103']);
    expect(ladder.asks.map(row => row.cumulative)).toEqual(['1', '6']);
  });

  it('returns empty sides and zero bars for an empty book', () => {
    const ladder = buildLadder(book({bids: [], asks: []}));
    expect(ladder.asks).toEqual([]);
    expect(ladder.bids).toEqual([]);
  });
});

describe('spreadAndMid', () => {
  it('reads the spread, the mid and the spread percent of the top of book', () => {
    const readout = spreadAndMid(
      book({
        bids: [
          ['99900', '2'],
          ['99899', '3'],
        ],
        asks: [
          ['100100', '1.5'],
          ['100101', '2.5'],
        ],
      })
    );
    expect(readout).not.toBeNull();
    expect(readout?.spread).toBe('200');
    expect(readout?.mid).toBe('100000');
    expect(readout?.spreadPct).toBe('0.20');
  });

  it('picks the best edges even from unordered levels', () => {
    const readout = spreadAndMid(
      book({
        bids: [
          ['99', '1'],
          ['100', '2'],
        ],
        asks: [
          ['102', '1'],
          ['101', '2'],
        ],
      })
    );
    expect(readout?.spread).toBe('1');
    expect(readout?.mid).toBe('100.5');
  });

  it('answers null without both edges', () => {
    expect(spreadAndMid(book({asks: []}))).toBeNull();
    expect(spreadAndMid(book({bids: []}))).toBeNull();
  });

  it('drops the percent when the mid is zero', () => {
    const readout = spreadAndMid(
      book({
        bids: [['-100', '1']],
        asks: [['100', '1']],
      })
    );
    expect(readout?.mid).toBe('0');
    expect(readout?.spreadPct).toBeNull();
  });
});

describe('mergeBook', () => {
  it('takes the first book and the newer of two', () => {
    const first = book();
    expect(mergeBook(null, first)).toBe(first);
    const newer = book({received_at_ms: 2_000, source: 'test.rest'});
    expect(mergeBook(first, newer)).toBe(newer);
  });

  it('drops a late answer older than the displayed book', () => {
    const current = book({received_at_ms: 2_000});
    const late = book({received_at_ms: 1_500, source: 'late'});
    expect(mergeBook(current, late)).toBe(current);
  });

  it('lets an equal timestamp win, as the stream orders state', () => {
    const current = book({received_at_ms: 2_000});
    const same = book({received_at_ms: 2_000, source: 'same'});
    expect(mergeBook(current, same)).toBe(same);
  });
});

describe('feedStatus', () => {
  const fresh = book({received_at_ms: 10_000});

  it('is connecting without a book and live with a fresh one', () => {
    expect(feedStatus(null, 'OPEN', 10_000)).toBe('connecting');
    expect(feedStatus(fresh, 'OPEN', 12_000)).toBe('live');
  });

  it('is stale past five seconds or when the engine flags it', () => {
    expect(feedStatus(fresh, 'OPEN', 15_001)).toBe('stale');
    expect(
      feedStatus(book({stale: true, received_at_ms: 10_000}), 'OPEN', 10_000)
    ).toBe('stale');
  });

  it('lets a reconnecting stream win over the book', () => {
    expect(feedStatus(fresh, 'RECONNECTING', 10_000)).toBe('reconnecting');
    expect(feedStatus(null, 'RECONNECTING', 10_000)).toBe('reconnecting');
  });
});

describe('statusLabel and statusBadge', () => {
  it('names the status and tones the badge', () => {
    expect(statusLabel('live')).toBe('Live');
    expect(statusLabel('stale')).toBe('Stale');
    expect(statusLabel('reconnecting')).toBe('Reconnecting');
    expect(statusLabel('connecting')).toBe('Connecting');
    expect(statusBadge('live')).toBe('j-badge--bid');
    expect(statusBadge('stale')).toBe('j-badge--muted');
    expect(statusBadge('reconnecting')).toBe('j-badge--muted');
    expect(statusBadge('connecting')).toBe('j-badge--muted');
  });
});

describe('symbolLabel and venueLabel', () => {
  it('shows the venue market id and the venue name', () => {
    expect(symbolLabel('binance:spot:BTCUSDT')).toBe('BTCUSDT');
    expect(venueLabel('binance:spot:BTCUSDT')).toBe('Binance USDⓈ-M');
  });

  it('falls back for malformed ids', () => {
    expect(symbolLabel('garbage')).toBe('garbage');
    expect(venueLabel('garbage')).toBeNull();
  });
});

describe('refusalText', () => {
  it('answers the OpenTern sentence for markets without a book', () => {
    // The Python engine's refusal.
    expect(
      refusalText(
        new Error('VALIDATION_FAILED: venue or market type has no order book')
      )
    ).toBe(NO_BOOK_MESSAGE);
    // The Rust router's refusal.
    expect(
      refusalText(
        new Error(
          'INVALID_REQUEST: venue or market type has no Rust order book'
        )
      )
    ).toBe(NO_BOOK_MESSAGE);
    // A Rust server without a book port.
    expect(
      refusalText(new Error('order books are not served by this Rust server'))
    ).toBe(NO_BOOK_MESSAGE);
  });

  it('leaves transient failures to the panel', () => {
    expect(refusalText(new Error('socket hung up'))).toBeNull();
    expect(refusalText('not an error object')).toBeNull();
  });
});
