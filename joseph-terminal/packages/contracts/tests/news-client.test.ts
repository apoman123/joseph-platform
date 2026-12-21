/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Route, query and error mapping tests for the licensed
 * news client ports: `GET /v1/news` and `GET /v1/news/sentiment` on the
 * market data client.
 */

import {describe, expect, it, vi} from 'vitest';
import {ApiError, HttpMarketDataClient} from '../src/client/http';

/** One recorded fetch call. */
interface Call {
  /** Request URL as a string. */
  url: string;
  /** Fetch init options. */
  init: RequestInit;
}

/**
 * Builds a fetch implementation that records calls and answers via the
 * callback.
 * @param respond Builds the response for one recorded call.
 * @return The fetch implementation and the recorded calls, in order.
 */
function recordingFetch(respond: (call: Call) => Response): {
  fetchImpl: typeof fetch;
  calls: Call[];
} {
  const calls: Call[] = [];
  const fetchImpl = vi.fn(async (url: string, init: RequestInit) => {
    const call: Call = {url, init};
    calls.push(call);
    return respond(call);
  });
  return {
    // The mock covers the call shapes these clients use, not every
    // overload of `fetch`.
    fetchImpl: fetchImpl as unknown as typeof fetch,
    calls,
  };
}

/**
 * Builds a JSON response.
 * @param body Value serialized as the response body.
 * @param status HTTP status.
 * @return Response.
 */
function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {status});
}

/**
 * Reads the query parameters of a recorded call.
 * @param call Recorded call.
 * @return Search parameters.
 */
function queryOf(call: Call): URLSearchParams {
  return new URL(call.url).searchParams;
}

describe('HttpMarketDataClient news routes', () => {
  it('maps the news route and its query, skipping absent filters', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpMarketDataClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    await client.getNews?.({symbol: 'BTCUSD', category: 'crypto', limit: 20});
    await client.getNews?.();
    expect(calls).toHaveLength(2);
    const feed = queryOf(calls[0] as Call);
    expect(calls[0]?.url.startsWith('http://e.test/v1/news?')).toBe(true);
    expect(feed.get('symbol')).toBe('BTCUSD');
    expect(feed.get('category')).toBe('crypto');
    expect(feed.get('limit')).toBe('20');
    // The bare call carries no query at all; the engine applies defaults.
    expect(calls[1]?.url).toBe('http://e.test/v1/news');
  });

  it('maps the sentiment route and its query', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpMarketDataClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    await client.getSentiment?.('AAPL');
    await client.getSentiment?.('AAPL', 'stocks');
    expect(calls).toHaveLength(2);
    expect(calls[0]?.url).toBe('http://e.test/v1/news/sentiment?symbol=AAPL');
    const verdict = queryOf(calls[1] as Call);
    expect(verdict.get('symbol')).toBe('AAPL');
    expect(verdict.get('category')).toBe('stocks');
  });

  it('rejects the missing-token 503 with the contract ApiError', async () => {
    const {fetchImpl} = recordingFetch(() =>
      json(
        {
          code: 'VENUE_UNAVAILABLE',
          message:
            'Marketaux news is not configured: set JOSEPH_MARKETAUX_API_KEY',
          trace_id: 't',
          retryable: false,
          field_errors: [],
        },
        503
      )
    );
    const client = new HttpMarketDataClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    await expect(client.getNews?.()).rejects.toBeInstanceOf(ApiError);
    await expect(client.getNews?.()).rejects.toMatchObject({
      status: 503,
      body: {code: 'VENUE_UNAVAILABLE'},
    });
  });
});
