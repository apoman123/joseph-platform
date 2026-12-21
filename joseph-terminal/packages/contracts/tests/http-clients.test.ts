/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Route, query and body mapping tests for the HTTP client
 * ports: transport option validation, error normalization and NDJSON
 * streaming, then one route check per method of the market data,
 * watchlist, screener, strategy, execution and workspace-set clients.
 */

import {describe, expect, it, vi} from 'vitest';
import {
  ApiError,
  HttpExecutionClient,
  HttpMarketDataClient,
  HttpMultiClient,
  HttpScreenerClient,
  HttpStrategyClient,
  HttpTransport,
  HttpWatchlistsClient,
  HttpWorkspaceSetClient,
} from '../src/client/http';
import type {
  AlertSubscription,
  AmendRequest,
  ClosePositionRequest,
  DeploymentRequest,
  KillSwitchRequest,
  MultiRunRequest,
  OrderIntentRequest,
  ScreenerSetupInput,
  ScreenInput,
  ScriptRun,
  StrategyActivationInput,
  WatchlistInput,
  WatchlistItemInput,
  WorkspaceSet,
} from '../src/generated/contracts';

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

describe('HttpTransport options and errors', () => {
  it('rejects a non-positive or non-finite read deadline', () => {
    for (const readTimeoutMs of [0, -1, Infinity, NaN]) {
      expect(
        () =>
          new HttpTransport({
            baseUrl: 'http://e.test',
            readTimeoutMs,
          })
      ).toThrow(RangeError);
    }
  });

  it('joins array query values with commas and skips undefined ones', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    await http.request('GET', '/v1/orders', {
      account_id: undefined,
      state: ['NEW', 'FILLED'],
      limit: 50,
    });
    const query = queryOf(calls[0] as Call);
    expect(query.get('state')).toBe('NEW,FILLED');
    expect(query.get('limit')).toBe('50');
    expect(query.has('account_id')).toBe(false);
  });

  it('parses an empty 2xx body as an empty object', async () => {
    const {fetchImpl} = recordingFetch(() => new Response(null, {status: 204}));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    await expect(http.request('DELETE', '/v1/x')).resolves.toEqual({});
  });

  it('normalizes a non-contract JSON error body into INTERNAL', async () => {
    const {fetchImpl} = recordingFetch(() => json({error: 'bad gateway'}, 502));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    const failure = http.request('GET', '/v1/x');
    await expect(failure).rejects.toBeInstanceOf(ApiError);
    await expect(failure).rejects.toMatchObject({
      status: 502,
      body: {code: 'INTERNAL', retryable: true},
    });
  });

  it('normalizes a 401 without a contract body into UNAUTHENTICATED', async () => {
    const {fetchImpl} = recordingFetch(() => new Response(null, {status: 401}));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    const failure = http.request('GET', '/v1/x');
    await expect(failure).rejects.toBeInstanceOf(ApiError);
    await expect(failure).rejects.toMatchObject({
      status: 401,
      body: {code: 'UNAUTHENTICATED', retryable: false},
    });
  });
});

describe('HttpTransport.stream', () => {
  it('delivers NDJSON records across chunk boundaries', async () => {
    const encoder = new TextEncoder();
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(encoder.encode('{"n":1}\n{"n":'));
        controller.enqueue(encoder.encode('2}\n{"n":3}'));
        controller.close();
      },
    });
    const {fetchImpl} = recordingFetch(() => new Response(stream));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    const records: unknown[] = [];
    await http.stream('/v1/studies/run', {}, record => {
      records.push(record);
    });
    expect(records).toEqual([{n: 1}, {n: 2}, {n: 3}]);
  });

  it('rejects a stream response without a body', async () => {
    const {fetchImpl} = recordingFetch(() => new Response(null));
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    await expect(
      http.stream('/v1/studies/run', {}, () => undefined)
    ).rejects.toThrow('Study response has no stream');
  });

  it('rejects a non-2xx stream with the contract error', async () => {
    const {fetchImpl} = recordingFetch(() =>
      json(
        {
          code: 'BAD_REQUEST',
          message: 'nope',
          trace_id: 't',
          retryable: false,
          field_errors: [],
        },
        400
      )
    );
    const http = new HttpTransport({baseUrl: 'http://e.test', fetchImpl});
    const failure = http.stream('/v1/studies/run', {}, () => undefined);
    await expect(failure).rejects.toBeInstanceOf(ApiError);
    await expect(failure).rejects.toMatchObject({status: 400});
  });
});

describe('HttpMarketDataClient routes', () => {
  it('maps every market data route and its query', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpMarketDataClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    await client.listVenues();
    await client.listInstruments({
      q: 'btc',
      limit: 10,
      prefer: Array.from({length: 501}, (_unused, i) => `id-${i}`),
    });
    await client.getCandles({
      instrumentId: 'nasdaq:stock:AAPL',
      timeframe: '5m',
      fromMs: 1,
      toMs: 2,
      limit: 3,
    });
    await client.getSnapshot('i');
    await client.getSnapshots(['a', 'b']);
    await client.getOrderBook('i', 10);
    await client.getSessions({calendar: 'XNYS', fromMs: 1, toMs: 2});
    await client.getExtendedHours?.('AAPL');
    expect(calls).toHaveLength(8);
    expect(calls[0]?.url).toBe('http://e.test/v1/venues');
    const instruments = queryOf(calls[1] as Call);
    expect(calls[1]?.url.startsWith('http://e.test/v1/instruments?')).toBe(
      true
    );
    expect(instruments.get('q')).toBe('btc');
    expect(instruments.get('limit')).toBe('10');
    // The engine reads the first 500 preferred ids; the client truncates.
    expect((instruments.get('prefer') ?? '').split(',')).toHaveLength(500);
    expect(instruments.has('venue')).toBe(false);
    const candles = queryOf(calls[2] as Call);
    expect(candles.get('instrument_id')).toBe('nasdaq:stock:AAPL');
    expect(candles.get('tf')).toBe('5m');
    expect(candles.get('from_ms')).toBe('1');
    expect(candles.get('to_ms')).toBe('2');
    expect(candles.get('limit')).toBe('3');
    expect(calls[3]?.url).toBe(
      'http://e.test/v1/market/snapshot?instrument_id=i'
    );
    expect(queryOf(calls[4] as Call).get('instrument_ids')).toBe('a,b');
    const book = queryOf(calls[5] as Call);
    expect(book.get('instrument_id')).toBe('i');
    expect(book.get('depth')).toBe('10');
    expect(calls[6]?.url).toBe(
      'http://e.test/v1/calendars/XNYS/sessions?from_ms=1&to_ms=2'
    );
    expect(calls[7]?.url).toBe(
      'http://e.test/v1/quotes/extended-hours?symbol=AAPL'
    );
  });

  it('rejects a failing candle read with the contract ApiError', async () => {
    const {fetchImpl} = recordingFetch(() =>
      json(
        {
          code: 'NOT_FOUND',
          message: 'unknown instrument',
          trace_id: 't',
          retryable: false,
          field_errors: [],
        },
        404
      )
    );
    const client = new HttpMarketDataClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const failure = client.getCandles({
      instrumentId: 'nope',
      timeframe: '5m',
    });
    await expect(failure).rejects.toBeInstanceOf(ApiError);
    await expect(failure).rejects.toMatchObject({status: 404});
  });
});

describe('HttpWatchlistsClient routes', () => {
  it('maps the watchlist CRUD routes', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpWatchlistsClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const input = {name: 'Core'} as unknown as WatchlistInput;
    const item = {instrument_id: 'i'} as unknown as WatchlistItemInput;
    await client.list();
    await client.create(input);
    await client.get('w/1');
    await client.replace('w/1', input);
    await client.remove('w/1');
    await client.addItem('w/1', item);
    await client.removeItem('w/1', 'i');
    expect(
      calls.map(call => `${call.init.method} ${new URL(call.url).pathname}`)
    ).toEqual([
      'GET /v1/watchlists',
      'POST /v1/watchlists',
      'GET /v1/watchlists/w%2F1',
      'PUT /v1/watchlists/w%2F1',
      'DELETE /v1/watchlists/w%2F1',
      'POST /v1/watchlists/w%2F1/items',
      'DELETE /v1/watchlists/w%2F1/items',
    ]);
    expect(JSON.parse(String(calls[1]?.init.body))).toEqual({name: 'Core'});
    expect(JSON.parse(String(calls[5]?.init.body))).toEqual({
      instrument_id: 'i',
    });
    expect(queryOf(calls[6] as Call).get('instrument_id')).toBe('i');
  });
});

describe('HttpMultiClient routes', () => {
  it('maps the multi-run and instrument-group routes', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpMultiClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const request = {
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['binance:spot:BTCUSDT'],
    } as unknown as MultiRunRequest;
    await client.listInstrumentGroups();
    await client.resolveGroup('crypto-top-n', 25);
    await client.launchMultiRun(request);
    await client.multiRunStatus('m/1');
    await client.cancelMultiRun('m/1');
    await client.listMultiRuns();
    await client.deleteMultiRun('m/1');
    expect(
      calls.map(
        call =>
          `${call.init.method} ${new URL(call.url).pathname}${new URL(call.url).search}`
      )
    ).toEqual([
      'GET /v1/instrument-groups',
      'GET /v1/instrument-groups/crypto-top-n/instruments?top_n=25',
      'POST /v1/backtests/multi',
      'GET /v1/backtests/multi/m%2F1',
      'POST /v1/backtests/multi/m%2F1/cancel',
      'GET /v1/backtests/multi',
      'DELETE /v1/backtests/multi/m%2F1',
    ]);
    expect(JSON.parse(String(calls[2]?.init.body))).toEqual({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['binance:spot:BTCUSDT'],
    });
  });
});

describe('HttpScreenerClient routes', () => {
  it('maps the screen job routes', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpScreenerClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const input = {name: 'Screen'} as unknown as ScreenInput;
    await client.run(input);
    await client.status('j 1');
    await client.cancel('j');
    await client.retry('j');
    expect(
      calls.map(call => `${call.init.method} ${new URL(call.url).pathname}`)
    ).toEqual([
      'POST /v1/screens',
      'GET /v1/screens/j%201',
      'POST /v1/screens/j/cancel',
      'POST /v1/screens/j/retry',
    ]);
    expect(JSON.parse(String(calls[0]?.init.body))).toEqual({name: 'Screen'});
  });

  it('maps the preset, output and setup routes', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpScreenerClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const input = {name: 'Setup'} as unknown as ScreenerSetupInput;
    await client.presets();
    await client.outputs('s');
    await client.outputs('s', 2);
    await client.listSetups();
    await client.createSetup(input);
    await client.getSetup('s/1');
    await client.replaceSetup('s/1', input);
    await client.removeSetup('s/1');
    expect(
      calls.map(call => `${call.init.method} ${new URL(call.url).pathname}`)
    ).toEqual([
      'GET /v1/screener/presets',
      'GET /v1/screener/outputs',
      'GET /v1/screener/outputs',
      'GET /v1/screener-setups',
      'POST /v1/screener-setups',
      'GET /v1/screener-setups/s%2F1',
      'PUT /v1/screener-setups/s%2F1',
      'DELETE /v1/screener-setups/s%2F1',
    ]);
    expect(queryOf(calls[1] as Call).has('version')).toBe(false);
    const withVersion = queryOf(calls[2] as Call);
    expect(withVersion.get('script_id')).toBe('s');
    expect(withVersion.get('version')).toBe('2');
  });
});

describe('HttpStrategyClient', () => {
  /**
   * Builds the fetch answers of a catalog-plus-owned-pages listing.
   * @return The fetch implementation and the recorded calls.
   */
  function scriptListing(): {fetchImpl: typeof fetch; calls: Call[]} {
    return recordingFetch(call => {
      const url = new URL(call.url);
      if (url.pathname === '/v1/scripts/catalog') {
        return json({
          scripts: [
            {
              script_id: 'plugin:rsi',
              origin: 'plugin',
              title: 'RSI',
              description: 'Relative strength',
              inputs: {},
              source_available: true,
              enabled: true,
            },
          ],
        });
      }
      if (url.pathname === '/v1/scripts') {
        if (url.searchParams.get('offset') === '0') {
          return json({
            runtime_enabled: true,
            rust_enabled: true,
            next_offset: 1,
            scripts: [
              {
                script_id: 'own-rsi',
                kind: 'strategy',
                name: 'Own RSI',
                version: 3,
                language: 'rust',
                defaults: {length: 14},
                source: 'src',
              },
              {
                script_id: 'own-macd',
                kind: 'indicator',
                name: 'Own MACD',
                version: 1,
                defaults: {},
                source: 'src',
              },
            ],
          });
        }
        return json({
          runtime_enabled: true,
          rust_enabled: true,
          next_offset: null,
          scripts: [],
        });
      }
      if (url.pathname.startsWith('/v1/scripts/')) {
        return json({source: 'src'});
      }
      throw new Error(`unexpected ${call.url}`);
    });
  }

  it('merges the catalog with every owned page and maps defaults', async () => {
    const {fetchImpl, calls} = scriptListing();
    const client = new HttpStrategyClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const list = await client.listStrategyScripts();
    expect(calls).toHaveLength(3);
    expect(queryOf(calls[0] as Call).get('kind')).toBe('strategy');
    expect(list.runtime_enabled).toBe(true);
    // The engine reports the build sandbox beside the Docker runtime.
    expect(list.rust_enabled).toBe(true);
    expect(list.scripts).toHaveLength(2);
    const [catalog, owned] = list.scripts;
    expect(catalog?.script_id).toBe('plugin:rsi');
    expect(catalog?.version).toBe(0);
    // A script without a declared language is Python, the schema default.
    expect(catalog?.language).toBe('python');
    expect(owned?.script_id).toBe('own-rsi');
    expect(owned?.origin).toBe('tenant');
    expect(owned?.version).toBe(3);
    expect(owned?.language).toBe('rust');
    expect(owned?.inputs).toMatchObject({
      length: {default: 14, title: 'length'},
    });
  });

  it('reads catalog and owned sources, refusing unpublished plugin source', async () => {
    const catalog = recordingFetch(call =>
      new URL(call.url).pathname === '/v1/scripts/catalog/plugin%3Ahidden'
        ? json({source: null})
        : json({source: 'owned code'})
    );
    const client = new HttpStrategyClient({
      baseUrl: 'http://e.test',
      fetchImpl: catalog.fetchImpl,
    });
    await expect(client.getStrategySource('own-rsi')).resolves.toBe(
      'owned code'
    );
    const failure = client.getStrategySource('plugin:hidden');
    await expect(failure).rejects.toBeInstanceOf(ApiError);
    await expect(failure).rejects.toMatchObject({
      status: 403,
      body: {code: 'FORBIDDEN'},
    });
  });

  it('copies a strategy with its declared input defaults', async () => {
    const {fetchImpl, calls} = scriptListing();
    const client = new HttpStrategyClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    // The listing answers are reused for the copy's source read.
    calls.length = 0;
    await client.copyStrategy('own-rsi', 'copy-1');
    const post = calls.find(call => call.init.method === 'POST');
    expect(post?.url).toBe('http://e.test/v1/scripts');
    expect(JSON.parse(String(post?.init.body))).toMatchObject({
      script_id: 'copy-1',
      kind: 'strategy',
      name: 'Own RSI (copy)',
      source: 'src',
      defaults: {length: 14},
    });
  });

  it('maps the backtest, activation, signal and alert routes', async () => {
    const {fetchImpl, calls} = recordingFetch(call => {
      const url = new URL(call.url);
      if (url.pathname === '/v1/scripts/catalog') return json({scripts: []});
      if (url.pathname === '/v1/scripts') {
        return json({runtime_enabled: false, next_offset: null, scripts: []});
      }
      return json({});
    });
    const client = new HttpStrategyClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const run = {bars: 100} as unknown as ScriptRun;
    const activation = {script_id: 's'} as unknown as StrategyActivationInput;
    const subscription = {
      subscription_id: 'sub/1',
    } as unknown as AlertSubscription;
    await client.backtestStrategy('s 1', run);
    await client.walkForward({
      instrument_id: 'i',
      timeframe: '1d',
      script_id: 's',
      n_splits: 3,
      train_ratio: 0.7,
      settings: {initial_capital: 1000, commission_pct: 0.05},
    });
    await client.listBacktestRuns();
    await client.getBacktestRun('r/1');
    await client.deleteBacktestRun('r/1');
    await client.listActivations();
    await client.createActivation(activation);
    await client.pauseActivation('a');
    await client.resumeActivation('a');
    await client.deleteActivation('a');
    await client.listSignals({
      strategyId: 's',
      kinds: ['ENTRY_CONFIRMED'],
      instrumentId: 'i',
      fromMs: 1,
      toMs: 2,
      limit: 5,
    });
    await client.listAlertSubscriptions();
    await client.putAlertSubscription(subscription);
    await client.deleteAlertSubscription('sub/1');
    await client.testAlertSubscription('sub/1');
    await client.getAlertDelivery('d');
    expect(
      calls.map(call => `${call.init.method} ${new URL(call.url).pathname}`)
    ).toEqual([
      'POST /v1/scripts/s%201/run',
      'POST /v1/backtests/walk-forward',
      'GET /v1/backtests',
      'GET /v1/backtests/r%2F1',
      'DELETE /v1/backtests/r%2F1',
      'GET /v1/strategy-activations',
      'POST /v1/strategy-activations',
      'POST /v1/strategy-activations/a/pause',
      'POST /v1/strategy-activations/a/resume',
      'DELETE /v1/strategy-activations/a',
      'GET /v1/signals',
      'GET /v1/alerts/subscriptions',
      'PUT /v1/alerts/subscriptions/sub%2F1',
      'DELETE /v1/alerts/subscriptions/sub%2F1',
      'POST /v1/alerts/subscriptions/sub%2F1/test',
      'GET /v1/alerts/deliveries/d',
    ]);
    expect(JSON.parse(String(calls[1]?.init.body))).toEqual({
      instrument_id: 'i',
      timeframe: '1d',
      script_id: 's',
      n_splits: 3,
      train_ratio: 0.7,
      settings: {initial_capital: 1000, commission_pct: 0.05},
    });
    const signals = queryOf(calls[10] as Call);
    expect(signals.get('strategy_id')).toBe('s');
    expect(signals.get('kind')).toBe('ENTRY_CONFIRMED');
    expect(signals.get('instrument_id')).toBe('i');
    expect(signals.get('from_ms')).toBe('1');
    expect(signals.get('to_ms')).toBe('2');
    expect(signals.get('limit')).toBe('5');
  });
});

describe('HttpExecutionClient routes', () => {
  it('maps the account, order, position, risk and deployment routes', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpExecutionClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const intent = {side: 'buy'} as unknown as OrderIntentRequest;
    const amend = {limit_price: '100'} as unknown as AmendRequest;
    const close = {fraction: 1} as unknown as ClosePositionRequest;
    const killSwitch = {scope: 'venue'} as unknown as KillSwitchRequest;
    const deployment = {script_id: 's'} as unknown as DeploymentRequest;
    await client.listAccounts();
    await client.getAccountSummary('a/1');
    await client.previewOrder(intent);
    await client.submitIntent(intent, 'key-1');
    await client.listOrders('acct', ['FILLED', 'CANCELED']);
    await client.cancelOrder('o/1');
    await client.amendOrder('o/1', amend);
    await client.listPositions('acct');
    await client.listFills();
    await client.closePositionPreview('p/1', close);
    await client.closePosition('p/1', close, 'key-2');
    await client.getKillSwitches();
    await client.setKillSwitch(killSwitch);
    await client.listAuditEvents('acct', 10);
    await client.listDeployments();
    await client.createDeployment(deployment);
    await client.disableDeployment('d/1');
    expect(
      calls.map(call => `${call.init.method} ${new URL(call.url).pathname}`)
    ).toEqual([
      'GET /v1/accounts',
      'GET /v1/accounts/a%2F1/summary',
      'POST /v1/orders/preview',
      'POST /v1/orders/intents',
      'GET /v1/orders',
      'POST /v1/orders/o%2F1/cancel',
      'POST /v1/orders/o%2F1/amend',
      'GET /v1/positions',
      'GET /v1/fills',
      'POST /v1/positions/p%2F1/close-preview',
      'POST /v1/positions/p%2F1/close',
      'GET /v1/risk/kill-switch',
      'POST /v1/risk/kill-switch',
      'GET /v1/audit/events',
      'GET /v1/deployments',
      'POST /v1/deployments',
      'POST /v1/deployments/d%2F1/disable',
    ]);
    expect(calls[3]?.init.headers).toMatchObject({
      'Idempotency-Key': 'key-1',
    });
    expect(calls[10]?.init.headers).toMatchObject({
      'Idempotency-Key': 'key-2',
    });
    const orders = queryOf(calls[4] as Call);
    expect(orders.get('account_id')).toBe('acct');
    expect(orders.get('state')).toBe('FILLED,CANCELED');
    expect(queryOf(calls[8] as Call).has('account_id')).toBe(false);
    const audit = queryOf(calls[13] as Call);
    expect(audit.get('account_id')).toBe('acct');
    expect(audit.get('limit')).toBe('10');
  });
});

describe('HttpWorkspaceSetClient', () => {
  it('reads and replaces the caller workspace set', async () => {
    const {fetchImpl, calls} = recordingFetch(() => json({}));
    const client = new HttpWorkspaceSetClient({
      baseUrl: 'http://e.test',
      fetchImpl,
    });
    const set = {workspaces: []} as unknown as WorkspaceSet;
    await client.load();
    await client.save(set);
    expect(calls[0]?.url).toBe('http://e.test/v1/terminal/workspaces');
    expect(calls[0]?.init.method).toBe('GET');
    expect(calls[1]?.init.method).toBe('PUT');
    expect(JSON.parse(String(calls[1]?.init.body))).toEqual({
      workspace_set: {workspaces: []},
    });
  });
});
