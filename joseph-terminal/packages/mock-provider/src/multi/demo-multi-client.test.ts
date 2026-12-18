/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO multi client: the group catalogue,
 * resolution, launch → progress → complete against the contract schemas,
 * and the error semantics the engine's multi routes answer with.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import {describe, expect, it} from 'vitest';
import {
  ApiError,
  isMultiBundle,
  type ErrorCode,
  type Watchlist,
  type WatchlistsClient,
} from '@joseph/contracts';
import {DemoMultiClient} from './demo-multi-client';

const SCHEMAS = join(__dirname, '..', '..', '..', 'contracts', 'schemas');
const SCHEMA = 'backtest-multi.schema.json';

/**
 * Builds a validator for one contract definition.
 * @param file Schema file.
 * @param def Definition name.
 * @return Validate function returning error text.
 */
function validator(file: string, def: string): (value: unknown) => string {
  const ajv = new Ajv2020({strict: false, allErrors: true});
  addFormats(ajv);
  for (const name of readdirSync(SCHEMAS)) {
    if (name.endsWith('.schema.json')) {
      ajv.addSchema(JSON.parse(readFileSync(join(SCHEMAS, name), 'utf8')));
    }
  }
  const validate = ajv.getSchema(
    `https://schemas.joseph.local/v1/${file}#/$defs/${def}`
  );
  return value => (validate?.(value) ? '' : JSON.stringify(validate?.errors));
}

/** Ticks the DEMO job queue until a launched run settles. */
async function settle(): Promise<void> {
  for (let tick = 0; tick < 4; tick += 1) {
    await new Promise(resolve => setTimeout(resolve, 0));
  }
}

/**
 * Asserts a promise rejects with the given ApiError status and code.
 * @param promise The promise to await.
 * @param status HTTP status.
 * @param code Contract error code.
 * @return Nothing.
 */
async function expectApiError(
  promise: Promise<unknown>,
  status: number,
  code: ErrorCode
): Promise<void> {
  try {
    await promise;
    expect.unreachable('expected a rejection');
  } catch (err) {
    expect(err).toBeInstanceOf(ApiError);
    const api = err as ApiError;
    expect(api.status).toBe(status);
    expect(api.body.code).toBe(code);
  }
}

describe('DemoMultiClient', () => {
  it('lists the seven presets in the crate declaration order', async () => {
    const client = new DemoMultiClient();
    const catalogue = await client.listInstrumentGroups();
    expect(catalogue.user_groups).toEqual([]);
    expect(catalogue.presets.map(preset => preset.group_id)).toEqual([
      'crypto-majors',
      'crypto-top-n',
      'sp500',
      'us-equities',
      'tw-equities',
      'perps',
      'treasury-rates',
    ]);
    expect(validator(SCHEMA, 'InstrumentGroupList')(catalogue)).toBe('');
  });

  it('resolves groups with top-N caps and refuses unknown ones', async () => {
    const client = new DemoMultiClient();
    const majors = await client.resolveGroup('crypto-majors');
    expect(majors.members).toHaveLength(3);
    expect(majors.rule).toEqual({kind: 'static_ids', ids: majors.members});
    const top = await client.resolveGroup('crypto-top-n', 2);
    expect(top.members).toHaveLength(2);
    expect(await client.resolveGroup('treasury-rates')).toMatchObject({
      members: [],
    });
    await expectApiError(
      client.resolveGroup('no-such-group'),
      404,
      'NOT_FOUND'
    );
  });

  it('launches, progresses and completes with a valid bundle', async () => {
    const client = new DemoMultiClient();
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
    });
    expect(launch.status).toBe('pending');
    expect(validator(SCHEMA, 'MultiRunLaunch')(launch)).toBe('');
    const pending = await client.multiRunStatus(launch.run_id);
    expect(pending.status).toBe('pending');
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    expect(done.status).toBe('complete');
    expect(done.outcomes.map(outcome => outcome.instrument_id)).toEqual([
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
    ]);
    expect(
      done.outcomes.every(outcome =>
        outcome.run_id?.startsWith('run_demo_multi_')
      )
    ).toBe(true);
    expect(isMultiBundle(done.aggregate)).toBe(true);
    expect(validator(SCHEMA, 'MultiRun')(done)).toBe('');
  });

  it('refuses an empty selection, an unknown script and the running cap', async () => {
    const client = new DemoMultiClient();
    await expectApiError(
      client.launchMultiRun({script_id: 'builtin:ema-trend-long', tf: '1h'}),
      422,
      'VALIDATION_FAILED'
    );
    await expectApiError(
      client.launchMultiRun({script_id: 'builtin:no-such', tf: '1h'}),
      404,
      'NOT_FOUND'
    );
    await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD'],
    });
    await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:ETHUSD'],
    });
    await expectApiError(
      client.launchMultiRun({
        script_id: 'builtin:ema-trend-long',
        tf: '1h',
        instrument_ids: ['mock:perp:SOLUSD'],
      }),
      409,
      'CONFLICT'
    );
  });

  it('seeds two completed runs, newest first', async () => {
    const client = new DemoMultiClient();
    const list = await client.listMultiRuns();
    expect(list.runs).toHaveLength(2);
    const [newest, older] = list.runs;
    if (!newest || !older) throw new Error('expected two seeded runs');
    expect(newest.created_at_ms).toBeGreaterThan(older.created_at_ms);
    expect(list.runs.every(run => run.status === 'complete')).toBe(true);
    expect(validator(SCHEMA, 'MultiRunList')(list)).toBe('');
    for (const run of list.runs) {
      const full = await client.multiRunStatus(run.run_id);
      expect(isMultiBundle(full.aggregate)).toBe(true);
      expect(full.outcomes.length).toBeGreaterThan(0);
    }
  });

  it('deletes runs and 404s unknown ids', async () => {
    const client = new DemoMultiClient();
    const list = await client.listMultiRuns();
    const seeded = list.runs[0];
    if (!seeded) throw new Error('expected a seeded run');
    const runId = seeded.run_id;
    await client.deleteMultiRun(runId);
    await expectApiError(
      client.multiRunStatus(runId),
      404,
      'NOT_FOUND'
    );
    await expectApiError(client.deleteMultiRun(runId), 404, 'NOT_FOUND');
  });

  it('expands watchlists through the injected watchlists client', async () => {
    const watchlist: Watchlist = {
      watchlist_id: 'wl_test',
      name: 'Test',
      sections: [
        {
          section_id: 's1',
          title: '',
          collapsed: false,
          instrument_ids: ['binance:spot:BTCUSDT'],
        },
      ],
      revision: 1,
      created_at_ms: 1,
      updated_at_ms: 1,
    };
    const watchlists = {
      list: async () => ({watchlists: [watchlist], as_of_ms: 1}),
    } as unknown as WatchlistsClient;
    const client = new DemoMultiClient({watchlists});
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      watchlist_ids: ['wl_test'],
    });
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    const expansion = done.resolution?.watchlists[0];
    expect(expansion?.instrument_ids).toEqual(['binance:spot:BTCUSDT']);
    expect(done.resolution?.selected).toEqual(['binance:spot:BTCUSDT']);
    await expectApiError(
      client.launchMultiRun({
        script_id: 'builtin:ema-trend-long',
        tf: '1h',
        watchlist_ids: ['wl_missing'],
      }),
      404,
      'NOT_FOUND'
    );
  });
});