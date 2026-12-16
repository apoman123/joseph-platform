/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview System-readiness tests for the single data-fetch seam:
 * the mock source serves the golden-derived contract fixture, and the
 * engine source (the Phase Q6 wiring) walks the real market-engine API —
 * the newest persisted run (or an explicit `runId`) through
 * `POST /v1/backtests/compare` — validating every payload through
 * `parseAnalyticsBundle`, failing loudly on missing runs or contract
 * violations, and exporting the tearsheet as a blob.
 */

import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  AnalyticsContractError,
  createEngineAnalyticsSource,
  createMockAnalyticsSource,
  type EngineAnalyticsConfig,
} from './data-source';
import {parseAnalyticsBundle} from './contract';
import fixture from './fixtures/mock-bundle.json';
import noBenchmarkFixture from './fixtures/mock-bundle-no-benchmark.json';

/** The engine config every test in the engine describe block uses. */
const CONFIG: EngineAnalyticsConfig = {
  baseUrl: 'http://api.test',
  getToken: () => 'tok-1',
};

/** One persisted run record, as the history API serves it. */
const RUN = {
  script_id: 'cross',
  instrument_id: 'mock:perp:BTCUSD',
  timeframe: '5m',
  settings: {limit: 120},
};

/**
 * Stubs `fetch` with URL-substring routing. More specific keys must come
 * first: `/v1/backtests` also matches `/v1/backtests/compare`.
 * @param routes Map of URL substring to the response to serve.
 */
function stubEngineFetch(
  routes: Record<string, {payload?: unknown; status?: number; blob?: string}>
): void {
  vi.stubGlobal(
    'fetch',
    vi.fn((input: unknown) => {
      const url = String(input);
      const key = Object.keys(routes).find(k => url.includes(k));
      const route = key === undefined ? undefined : routes[key];
      const status = route?.status ?? 200;
      return Promise.resolve({
        ok: status >= 200 && status < 300,
        status,
        json: () => Promise.resolve(route?.payload),
        blob: () => Promise.resolve(new Blob([route?.blob ?? ''])),
      });
    })
  );
}

/**
 * Routes serving one healthy run + compare pair.
 * @param analytics The compare row's analytics payload.
 * @return The route map.
 */
function healthyRoutes(
  analytics: unknown
): Record<string, {payload?: unknown; status?: number; blob?: string}> {
  return {
    '/v1/backtests/compare': {payload: {ranking: [{analytics}]}},
    '/v1/backtests': {payload: {runs: [RUN]}},
  };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('mock analytics source', () => {
  it('serves the with-benchmark contract fixture', async () => {
    const bundle = await createMockAnalyticsSource().load({});
    expect(bundle.meta.symbol).toBe('MOCK:STRAT-A');
    expect(bundle.meta.benchmark_symbol).toBe('MOCK:BENCH');
    expect(bundle.series.benchmark_equity).not.toBeNull();
    expect(Object.keys(bundle.metrics).length).toBe(
      Object.keys(fixture.metrics).length
    );
  });

  it('serves the no-benchmark fixture shape through the parser', () => {
    expect(noBenchmarkFixture.meta.benchmark_symbol).toBeNull();
    expect(noBenchmarkFixture.series.benchmark_equity).toBeNull();
  });

  it('offers no tearsheet export', () => {
    expect(createMockAnalyticsSource().exportTearsheet).toBeUndefined();
  });
});

describe('engine analytics source (Q6 wiring)', () => {
  it('walks the newest run through compare into a validated bundle', async () => {
    stubEngineFetch(healthyRoutes(fixture));
    const bundle = await createEngineAnalyticsSource(CONFIG).load({});
    expect(bundle.meta.symbol).toBe('MOCK:STRAT-A');
    expect(bundle.schema_version).toBe(1);
    const calls = vi.mocked(globalThis.fetch).mock.calls;
    expect(calls).toHaveLength(2);
    expect(String(calls[0]?.[0])).toContain('http://api.test/v1/backtests');
    const compareInit = calls[1]?.[1] as
      {body?: string; headers?: Record<string, string>} | undefined;
    expect(String(compareInit?.body)).toContain('"script_ids":["cross"]');
    expect(String(compareInit?.body)).toContain(
      '"instrument_id":"mock:perp:BTCUSD"'
    );
    expect(String(compareInit?.body)).toContain('"timeframe":"5m"');
    expect(String(compareInit?.body)).toContain('"limit":120');
    expect(compareInit?.headers?.Authorization).toBe('Bearer tok-1');
  });

  it('honours an explicit runId hint against the single-run endpoint', async () => {
    stubEngineFetch({
      '/v1/backtests/compare': {payload: {ranking: [{analytics: fixture}]}},
      '/v1/backtests/run-7': {payload: RUN},
    });
    const bundle = await createEngineAnalyticsSource(CONFIG).load({
      runId: 'run-7',
    });
    expect(bundle.meta.symbol).toBe('MOCK:STRAT-A');
    const calls = vi.mocked(globalThis.fetch).mock.calls;
    expect(String(calls[0]?.[0])).toContain('/v1/backtests/run-7');
  });

  it('fails loudly when no runs exist yet', async () => {
    stubEngineFetch({'/v1/backtests': {payload: {runs: []}}});
    await expect(createEngineAnalyticsSource(CONFIG).load({})).rejects.toThrow(
      /No backtest runs/
    );
  });

  it('parses the no-benchmark payload without crashing', async () => {
    stubEngineFetch(healthyRoutes(noBenchmarkFixture));
    const bundle = await createEngineAnalyticsSource(CONFIG).load({});
    expect(bundle.meta.benchmark_symbol).toBeNull();
    expect(bundle.series.benchmark_equity).toBeNull();
  });

  it('rejects a payload that violates the contract', async () => {
    stubEngineFetch(healthyRoutes({schema_version: 1, meta: {symbol: 42}}));
    await expect(createEngineAnalyticsSource(CONFIG).load({})).rejects.toThrow(
      AnalyticsContractError
    );
  });

  it('rejects when the compare row carries no analytics', async () => {
    stubEngineFetch({
      '/v1/backtests/compare': {payload: {results: [{rank: 1}]}},
      '/v1/backtests': {payload: {runs: [RUN]}},
    });
    await expect(createEngineAnalyticsSource(CONFIG).load({})).rejects.toThrow(
      AnalyticsContractError
    );
  });

  it('surfaces HTTP failures from the history endpoint', async () => {
    stubEngineFetch({'/v1/backtests': {payload: {}, status: 500}});
    await expect(createEngineAnalyticsSource(CONFIG).load({})).rejects.toThrow(
      /HTTP 500/
    );
  });

  it('surfaces HTTP failures from the compare endpoint', async () => {
    stubEngineFetch({
      '/v1/backtests/compare': {payload: {}, status: 502},
      '/v1/backtests': {payload: {runs: [RUN]}},
    });
    await expect(createEngineAnalyticsSource(CONFIG).load({})).rejects.toThrow(
      /HTTP 502/
    );
  });

  it('omits the Authorization header without a token', async () => {
    stubEngineFetch(healthyRoutes(fixture));
    await createEngineAnalyticsSource({
      baseUrl: 'http://api.test',
      getToken: () => '',
    }).load({});
    const calls = vi.mocked(globalThis.fetch).mock.calls;
    const init = calls[0]?.[1] as
      {headers?: Record<string, string>} | undefined;
    expect(init?.headers?.Authorization).toBeUndefined();
  });

  it('exports the tearsheet as an HTML blob', async () => {
    stubEngineFetch({
      '/v1/backtests/tearsheet': {blob: '<html>tearsheet</html>'},
    });
    const bundle = parseAnalyticsBundle(fixture);
    if (bundle === null) throw new Error('fixture must parse');
    const source = createEngineAnalyticsSource(CONFIG);
    if (source.exportTearsheet === undefined) {
      throw new Error('the engine source must export');
    }
    const blob = await source.exportTearsheet(bundle);
    expect(await blob.text()).toBe('<html>tearsheet</html>');
    const calls = vi.mocked(globalThis.fetch).mock.calls;
    expect(String(calls[0]?.[0])).toContain(
      '/v1/backtests/tearsheet?mode=html'
    );
  });
});
