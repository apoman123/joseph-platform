/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the order-flow widget: the depth
 * ladder of the selected instrument, the spread and mid readout, the
 * stream merge (newer books win, late and foreign ones drop), the
 * stream-refusal fallback, the no-book and transient-failure states,
 * the refresh button, the DEMO ladder and the unsubscribe on dispose.
 */

import {
  type ChannelSpec,
  type MarketDataClient,
  type OrderBook,
  type StreamClient,
  type StreamEnvelope,
  type StreamStatus,
} from '@joseph/contracts';
import {DemoMarketDataClient} from '@joseph/mock-provider';
import {act, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  fakeMarketClient,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {ORDER_FLOW_FEATURE} from './index';
import {NO_BOOK_MESSAGE} from './order-flow-model';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
  vi.useRealTimers();
});

/**
 * Builds an order book around a clean top of book.
 * @param overrides Fields replacing the defaults.
 * @return Order book.
 */
function book(overrides: Partial<OrderBook> = {}): OrderBook {
  const now = Date.now();
  return {
    instrument_id: 'mock:perp:BTCUSD',
    venue_sequence: 7,
    snapshot_ts_ms: now,
    received_at_ms: now,
    bids: [
      ['99900', '2'],
      ['99899', '3'],
    ],
    asks: [
      ['100100', '1.5'],
      ['100101', '2.5'],
    ],
    depth: 2,
    stale: false,
    source: 'test.ws',
    checksum_verified: null,
    ...overrides,
  };
}

/** A stream whose subscriptions and envelopes tests drive by hand. */
interface TestStream {
  /** The stream client under test. */
  stream: StreamClient;
  /** Channels of every subscription, in order. */
  subscriptions: Array<readonly ChannelSpec[]>;
  /** Sends one envelope to every live subscription handler. */
  emit: (type: StreamEnvelope['type'], payload: object) => void;
  /** The unsubscribe function handed to the widget. */
  unsubscribe: ReturnType<typeof vi.fn>;
  /** Reports a connection status to the widget. */
  setStatus: (status: StreamStatus) => void;
}

/**
 * Builds a hand-driven stream: subscriptions are recorded, envelopes and
 * statuses are pushed by the test.
 * @return Stream client with its control handles.
 */
function testStream(): TestStream {
  const handlers: Array<(envelope: StreamEnvelope) => void> = [];
  const statusHandlers: Array<(status: StreamStatus) => void> = [];
  const subscriptions: Array<readonly ChannelSpec[]> = [];
  const unsubscribe = vi.fn();
  let sequence = 0;
  const stream: StreamClient = {
    subscribe: (channels, handler) => {
      subscriptions.push(channels);
      handlers.push(handler);
      return unsubscribe;
    },
    onStatus: handler => {
      statusHandlers.push(handler);
      return () => undefined;
    },
    close: () => undefined,
  };
  return {
    stream,
    subscriptions,
    emit(type, payload) {
      sequence += 1;
      act(() => {
        for (const handler of [...handlers]) {
          handler({
            type,
            event_id: `test-${sequence}`,
            schema_version: 1,
            sequence,
            event_ts_ms: Date.now(),
            correlation_id: null,
            channel: null,
            payload,
          });
        }
      });
    },
    unsubscribe,
    setStatus(status) {
      act(() => {
        for (const handler of [...statusHandlers]) {
          handler(status);
        }
      });
    },
  };
}

/**
 * Builds a stream that reports itself open and never emits.
 * @return Stream client.
 */
function silentStream(): StreamClient {
  return {
    subscribe: () => () => undefined,
    onStatus: handler => {
      handler('OPEN');
      return () => undefined;
    },
    close: () => undefined,
  };
}

/**
 * Returns the text of one cell of a ladder row (1 price, 2 size, 3 total).
 * @param row The row element.
 * @param cell The cell index.
 * @return The cell text, empty when missing.
 */
function cell(row: HTMLElement, cell: number): string {
  return row.children[cell]?.textContent ?? '';
}

/**
 * Renders the order-flow widget over a market client.
 * @param market Market data client override.
 * @param stream Market stream override.
 * @param instrumentId Initial selection.
 * @return Render result with context and disposer.
 */
async function renderFlow(
  market: MarketDataClient,
  stream: StreamClient = silentStream(),
  instrumentId = 'mock:perp:BTCUSD'
): Promise<RenderedFeature> {
  const result = await renderFeature(
    ORDER_FLOW_FEATURE,
    'side-panel',
    undefined,
    createFakeContext({
      clients: {market, marketStream: stream},
      selection: {instrumentId},
    })
  );
  rendered = result;
  return result;
}

/**
 * Lets pending frames and microtasks run.
 * @return A promise resolving after a short real-time wait.
 */
function settle(): Promise<void> {
  return new Promise(resolve => setTimeout(resolve, 50));
}

describe('order-flow widget', () => {
  it('loads the depth ladder of the selected instrument', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    await renderFlow({...fakeMarketClient(), getOrderBook}, stream.stream);
    const ladder = await screen.findByTestId('order-flow-ladder');
    expect(getOrderBook).toHaveBeenCalledWith('mock:perp:BTCUSD');
    expect(stream.subscriptions).toEqual([
      [{channel: 'orderbook', instrument_id: 'mock:perp:BTCUSD'}],
    ]);
    expect(screen.getByTestId('order-flow-symbol')).toHaveTextContent('BTCUSD');
    const rows = within(ladder).getAllByTestId('order-flow-row');
    expect(rows).toHaveLength(4);
    const askRows = rows.filter(row => row.getAttribute('data-side') === 'ask');
    const bidRows = rows.filter(row => row.getAttribute('data-side') === 'bid');
    // Asks render highest first, so the best ask sits by the spread row.
    expect(askRows.map(row => cell(row, 1))).toEqual(['100101', '100100']);
    expect(askRows.map(row => cell(row, 3))).toEqual(['4', '1.5']);
    expect(bidRows.map(row => cell(row, 1))).toEqual(['99900', '99899']);
    expect(bidRows.map(row => cell(row, 3))).toEqual(['2', '5']);
    expect(screen.getByTestId('order-flow-mid')).toHaveTextContent('100000');
    expect(screen.getByTestId('order-flow-spread')).toHaveTextContent(
      '200 (0.20%)'
    );
    expect(screen.getByTestId('order-flow-status')).toHaveTextContent('Live');
  });

  it('follows the chart symbol to another instrument', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    const result = await renderFlow(
      {...fakeMarketClient(), getOrderBook},
      stream.stream
    );
    await screen.findByTestId('order-flow-ladder');
    act(() => void result.ctx.select({instrumentId: 'mock:perp:ETHUSD'}));
    await waitFor(
      () => void expect(getOrderBook).toHaveBeenCalledWith('mock:perp:ETHUSD')
    );
    expect(stream.subscriptions).toEqual([
      [{channel: 'orderbook', instrument_id: 'mock:perp:BTCUSD'}],
      [{channel: 'orderbook', instrument_id: 'mock:perp:ETHUSD'}],
    ]);
    expect(stream.unsubscribe).toHaveBeenCalledTimes(1);
  });

  it('applies a streamed book and drops older or foreign ones', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    await renderFlow({...fakeMarketClient(), getOrderBook}, stream.stream);
    await screen.findByTestId('order-flow-ladder');
    stream.emit(
      'orderbook.updated',
      book({
        received_at_ms: 1,
        bids: [['12345', '1']],
        asks: [['12346', '1']],
      })
    );
    stream.emit(
      'orderbook.updated',
      book({
        instrument_id: 'binance:spot:BTCUSDT',
        received_at_ms: Date.now() + 1,
        bids: [['54321', '1']],
        asks: [['54322', '1']],
      })
    );
    await settle();
    expect(screen.queryByText('12345')).toBeNull();
    expect(screen.queryByText('54321')).toBeNull();
    stream.emit(
      'orderbook.updated',
      book({
        received_at_ms: Date.now() + 2,
        bids: [['99950', '1']],
        asks: [['100050', '2']],
      })
    );
    await screen.findByText('100050');
    expect(screen.getByTestId('order-flow-spread')).toHaveTextContent(
      '100 (0.10%)'
    );
  });

  it('refetches the book when the stream requires a snapshot', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    await renderFlow({...fakeMarketClient(), getOrderBook}, stream.stream);
    await screen.findByTestId('order-flow-ladder');
    stream.emit('snapshot_required', {
      reason: 'the server restarted',
      channels: ['orderbook:mock:perp:BTCUSD'],
    });
    await waitFor(() => void expect(getOrderBook).toHaveBeenCalledTimes(2));
  });

  it('keeps the ladder and notes the refusal when the stream has no book channel', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    await renderFlow({...fakeMarketClient(), getOrderBook}, stream.stream);
    await screen.findByTestId('order-flow-ladder');
    stream.emit('error', {
      code: 'VALIDATION_FAILED',
      message: "unsupported market channel: 'orderbook'",
    });
    const note = await screen.findByTestId('order-flow-stream-note');
    expect(note).toHaveTextContent("unsupported market channel: 'orderbook'");
    expect(note).toHaveTextContent('refreshing over REST every 5 s');
    expect(screen.getByTestId('order-flow-ladder')).toBeInTheDocument();
  });

  it('answers a market without a book and stops polling it', async () => {
    const getOrderBook = vi.fn(async () => {
      throw new Error(
        'VALIDATION_FAILED: venue or market type has no order book'
      );
    });
    await renderFlow({...fakeMarketClient(), getOrderBook});
    const refusal = await screen.findByTestId('order-flow-no-book');
    expect(refusal).toHaveTextContent(NO_BOOK_MESSAGE);
    expect(screen.queryByTestId('order-flow-error')).toBeNull();
    await userEvent.setup().click(screen.getByTestId('order-flow-refresh'));
    await settle();
    expect(getOrderBook).toHaveBeenCalledTimes(1);
  });

  it('shows a transient failure verbatim', async () => {
    const getOrderBook = vi.fn(async () => {
      throw new Error('socket hung up');
    });
    await renderFlow({...fakeMarketClient(), getOrderBook});
    const error = await screen.findByTestId('order-flow-error');
    expect(error).toHaveTextContent('socket hung up');
    expect(screen.queryByTestId('order-flow-no-book')).toBeNull();
  });

  it('refuses honestly when the engine has no order-book route', async () => {
    const stream = testStream();
    const market = {
      ...fakeMarketClient(),
      getOrderBook: undefined as unknown as MarketDataClient['getOrderBook'],
    };
    await renderFlow(market, stream.stream);
    const unavailable = await screen.findByTestId('order-flow-unavailable');
    expect(unavailable).toHaveTextContent(
      'This engine does not serve order books.'
    );
    expect(stream.subscriptions).toEqual([]);
  });

  it('shows the loading state and Connecting status before the first book', async () => {
    const pending = new Promise<OrderBook>(() => undefined);
    await renderFlow({...fakeMarketClient(), getOrderBook: () => pending});
    expect(screen.getByTestId('order-flow-loading')).toHaveTextContent(
      'Loading order book…'
    );
    expect(screen.getByTestId('order-flow-status')).toHaveTextContent(
      'Connecting'
    );
  });

  it('shows the empty state for a book without levels', async () => {
    await renderFlow({
      ...fakeMarketClient(),
      getOrderBook: async () => book({bids: [], asks: []}),
    });
    const empty = await screen.findByTestId('order-flow-empty');
    expect(empty).toHaveTextContent('No book levels for BTCUSD.');
    expect(screen.queryByTestId('order-flow-ladder')).toBeNull();
  });

  it('renders the DEMO ladder the mock provider serves', async () => {
    await renderFlow(new DemoMarketDataClient());
    const ladder = await screen.findByTestId('order-flow-ladder');
    expect(
      within(ladder).getAllByTestId('order-flow-row').length
    ).toBeGreaterThan(0);
    expect(screen.getByTestId('order-flow-venue')).toHaveTextContent(
      'Demo venue'
    );
  });

  it('refreshes on demand and reports a reconnecting stream', async () => {
    const getOrderBook = vi.fn(async () => book());
    const stream = testStream();
    await renderFlow({...fakeMarketClient(), getOrderBook}, stream.stream);
    await screen.findByTestId('order-flow-ladder');
    await userEvent.setup().click(screen.getByTestId('order-flow-refresh'));
    await waitFor(() => void expect(getOrderBook).toHaveBeenCalledTimes(2));
    stream.setStatus('RECONNECTING');
    expect(screen.getByTestId('order-flow-status')).toHaveTextContent(
      'Reconnecting'
    );
  });

  it('unsubscribes from the book when the panel closes', async () => {
    const stream = testStream();
    const result = await renderFlow(
      {...fakeMarketClient(), getOrderBook: async () => book()},
      stream.stream
    );
    await screen.findByTestId('order-flow-ladder');
    // Closing the tab unmounts the view, like the shell does.
    result.unmount();
    expect(stream.unsubscribe).toHaveBeenCalledTimes(1);
  });
});
