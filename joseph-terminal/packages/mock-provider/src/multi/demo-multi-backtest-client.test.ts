/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO multi client: the group catalogue,
 * resolution, launch → progress → complete against the contract schemas,
 * the error semantics the engine's multi routes answer with, the group
 * and watchlist expansions of a launch, the cancel semantics of a
 * working run and the background-job failure path. Named after the
 * feature so the scoped `multi-backtest` test run picks it up
 * alongside the web feature tests.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import {describe, expect, it, vi} from 'vitest';
import {
  ApiError,
  isMultiBundle,
  type ErrorCode,
  type Watchlist,
  type WatchlistsClient,
} from '@joseph/contracts';
import {DEMO_SAMPLE_STRATEGY_ID} from '../strategy/demo-sample-strategy';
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
    // Without a cap the top-N preset falls back to its default.
    const uncapped = await client.resolveGroup('crypto-top-n');
    expect(uncapped.members).toHaveLength(3);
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

  it('launches preset groups with a top-N cap and de-duplicates the selection', async () => {
    const client = new DemoMultiClient();
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD'],
      group_ids: ['crypto-majors', 'crypto-top-n'],
      group_top_n: 2,
    });
    const pending = await client.multiRunStatus(launch.run_id);
    expect(pending.selection).toEqual({
      instrument_ids: ['mock:perp:BTCUSD'],
      group_ids: ['crypto-majors', 'crypto-top-n'],
      group_top_n: 2,
      watchlist_ids: [],
    });
    // The cap reaches both groups; the static preset ignores it.
    expect(
      pending.resolution?.groups.map(group => [
        group.group_id,
        group.top_n,
        group.instrument_ids.length,
      ])
    ).toEqual([
      ['crypto-majors', 2, 3],
      ['crypto-top-n', 2, 2],
    ]);
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    expect(done.status).toBe('complete');
    // The explicit instrument and the group members, de-duplicated.
    expect(done.resolution?.selected).toEqual([
      'mock:perp:BTCUSD',
      'binance:spot:BTCUSDT',
      'binance:spot:ETHUSDT',
      'binance:spot:SOLUSDT',
    ]);
    expect(done.outcomes).toHaveLength(4);
    expect(isMultiBundle(done.aggregate)).toBe(true);
    expect(validator(SCHEMA, 'MultiRun')(done)).toBe('');
  });

  it('refuses an unknown group in the launch selection', async () => {
    const client = new DemoMultiClient();
    await expectApiError(
      client.launchMultiRun({
        script_id: 'builtin:ema-trend-long',
        tf: '1h',
        group_ids: ['no-such-group'],
      }),
      404,
      'NOT_FOUND'
    );
    // The refusal left no run behind.
    const list = await client.listMultiRuns();
    expect(list.runs).toHaveLength(2);
  });

  it('refuses watchlists when no watchlist service is injected', async () => {
    const client = new DemoMultiClient();
    await expectApiError(
      client.launchMultiRun({
        script_id: 'builtin:ema-trend-long',
        tf: '1h',
        watchlist_ids: ['wl_any'],
      }),
      404,
      'NOT_FOUND'
    );
  });

  it('completes a run whose watchlist expands to no instruments', async () => {
    const watchlists = {
      list: async () => ({
        watchlists: [
          {
            watchlist_id: 'wl_empty',
            name: 'Empty',
            sections: [],
            revision: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
          },
        ],
        as_of_ms: 1,
      }),
    } as unknown as WatchlistsClient;
    const client = new DemoMultiClient({watchlists});
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      watchlist_ids: ['wl_empty'],
    });
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    expect(done.status).toBe('complete');
    expect(done.resolution?.watchlists[0]?.instrument_ids).toEqual([]);
    expect(done.outcomes).toEqual([]);
    expect(done.aggregate).toBeNull();
    expect(done.periods_per_year).toBeNull();
    const list = await client.listMultiRuns();
    const row = list.runs.find(item => item.run_id === launch.run_id);
    expect(row).toMatchObject({
      instruments: 0,
      completed: 0,
      failed: 0,
      status: 'complete',
    });
  });

  it('accepts the DEMO sample strategy id', async () => {
    const client = new DemoMultiClient();
    const launch = await client.launchMultiRun({
      script_id: DEMO_SAMPLE_STRATEGY_ID,
      tf: '4h',
      instrument_ids: ['mock:perp:ETHUSD'],
    });
    expect(launch.status).toBe('pending');
    expect(launch.script_id).toBe(DEMO_SAMPLE_STRATEGY_ID);
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    expect(done.status).toBe('complete');
    expect(done.timeframe).toBe('4h');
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

  it('marks the run failed when the background job crashes', async () => {
    const client = new DemoMultiClient();
    // The DEMO job queue dies while the run works: the launch still
    // answers pending, then the stored run turns failed.
    const timers = vi.spyOn(globalThis, 'setTimeout').mockImplementation(() => {
      throw new Error('demo job crashed');
    });
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD'],
    });
    timers.mockRestore();
    await settle();
    const done = await client.multiRunStatus(launch.run_id);
    expect(done.status).toBe('failed');
    expect(done.error).toBe('demo job crashed');
    const list = await client.listMultiRuns();
    const row = list.runs.find(item => item.run_id === launch.run_id);
    expect(row).toMatchObject({
      status: 'failed',
      error: 'demo job crashed',
      // The resolution survived the crash; the outcomes did not land.
      instruments: 1,
      completed: 0,
      failed: 0,
    });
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
    await expectApiError(client.multiRunStatus(runId), 404, 'NOT_FOUND');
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

  it('cancels a pending run and its job stops at the next step', async () => {
    const client = new DemoMultiClient();
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
    });
    // The job has not stepped yet: the cancel lands on the pending run.
    const cancelled = await client.cancelMultiRun(launch.run_id);
    expect(cancelled.status).toBe('cancelled');
    expect(validator(SCHEMA, 'MultiRun')(cancelled)).toBe('');
    await settle();
    const after = await client.multiRunStatus(launch.run_id);
    expect(after.status).toBe('cancelled');
    expect(after.outcomes).toEqual([]);
    expect(after.aggregate).toBeNull();
    const list = await client.listMultiRuns();
    const row = list.runs.find(item => item.run_id === launch.run_id);
    expect(row).toMatchObject({
      status: 'cancelled',
      completed: 0,
      failed: 0,
    });
  });

  it('cancels a running run mid-flight', async () => {
    const client = new DemoMultiClient();
    const launch = await client.launchMultiRun({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      instrument_ids: ['mock:perp:BTCUSD'],
    });
    // One tick: the job moved the run to running.
    await new Promise(resolve => setTimeout(resolve, 0));
    const mid = await client.multiRunStatus(launch.run_id);
    expect(mid.status).toBe('running');
    const cancelled = await client.cancelMultiRun(launch.run_id);
    expect(cancelled.status).toBe('cancelled');
    await settle();
    const after = await client.multiRunStatus(launch.run_id);
    expect(after.status).toBe('cancelled');
    // The abandoned instruments keep no outcome.
    expect(after.outcomes).toEqual([]);
    expect(after.aggregate).toBeNull();
  });

  it('answers a finished run unchanged and 404s unknown ids', async () => {
    const client = new DemoMultiClient();
    const list = await client.listMultiRuns();
    const seeded = list.runs[0];
    if (!seeded) throw new Error('expected a seeded run');
    const finished = await client.cancelMultiRun(seeded.run_id);
    expect(finished.status).toBe('complete');
    await expectApiError(
      client.cancelMultiRun('mrun_deadbeefdeadbeef'),
      404,
      'NOT_FOUND'
    );
  });
});
