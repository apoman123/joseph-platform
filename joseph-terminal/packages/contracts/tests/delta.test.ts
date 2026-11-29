/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for study-result patches and their client use. */

import {describe, expect, it, vi} from 'vitest';
import {applyResultPatch} from '../src/client/delta';
import {PythonClient} from '../src/client/python';
import type {ScriptBatchRun} from '../src/generated/contracts';

describe('applyResultPatch', () => {
  it('rebuilds the new value and leaves the base untouched', () => {
    const base = {
      plots: [{name: 'EMA', points: [{v: 1}, {v: 2}]}],
      gone: true,
      kept: {deep: [1]},
    };
    const frozen = structuredClone(base);
    const patched = applyResultPatch(base, {
      $o: {
        plots: {
          $l: 1,
          $p: {
            '0': {
              $o: {
                points: {
                  $l: 3,
                  $p: {'1': {$o: {v: {$v: 5}}}, '2': {$v: {v: 6}}},
                },
              },
            },
          },
        },
        added: {$v: 'x'},
      },
      $d: ['gone'],
    });
    expect(patched).toEqual({
      plots: [{name: 'EMA', points: [{v: 1}, {v: 5}, {v: 6}]}],
      kept: {deep: [1]},
      added: 'x',
    });
    expect(base).toEqual(frozen);
    expect((patched as typeof base).kept).toBe(base.kept);
    expect(applyResultPatch(base, {})).toBe(base);
    expect(applyResultPatch([1, 2, 3], {$l: 1, $p: {}})).toEqual([1]);
  });

  it('rejects patches that do not fit', () => {
    expect(() => applyResultPatch(1, {$l: 1, $p: {}})).toThrow('does not fit');
    expect(() => applyResultPatch([], {$l: 1, $p: {'4': {$v: 1}}})).toThrow(
      'Invalid'
    );
    expect(() => applyResultPatch({}, {$o: {a: 1}})).toThrow('Invalid');
  });
});

const BATCH: ScriptBatchRun = {
  instrument_id: 'mock:perp:BTCUSD',
  tf: '1m',
  limit: 10,
  include_open: true,
  runs: [{script_id: 'builtin:ema'}],
};

describe('PythonClient study patches', () => {
  it('sends the held etag and hands callers whole results', async () => {
    const result = {kind: 'indicator', plots: [{name: 'EMA', points: [1]}]};
    const answers = [
      {results: [{script_id: 'builtin:ema', etag: 'a'.repeat(32), result}]},
      {
        results: [
          {
            script_id: 'builtin:ema',
            etag: 'b'.repeat(32),
            patch: {
              $o: {
                plots: {
                  $l: 1,
                  $p: {'0': {$o: {points: {$l: 2, $p: {'1': {$v: 2}}}}}},
                },
              },
            },
          },
        ],
      },
      {
        results: [
          {
            script_id: 'builtin:ema',
            etag: 'c'.repeat(32),
            patch: {$l: 1, $p: {}},
          },
        ],
      },
      {results: [{script_id: 'builtin:ema', error: 'Fixture'}]},
    ];
    const bodies: Array<Record<string, unknown>> = [];
    const fetchImpl = vi.fn(async (_url: string, init: RequestInit) => {
      bodies.push(JSON.parse(String(init.body)) as Record<string, unknown>);
      return new Response(JSON.stringify(answers.shift()), {status: 200});
    });
    const client = new PythonClient({
      baseUrl: 'http://engine.test/',
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    const runs = (index: number) =>
      (bodies[index]?.runs as Array<Record<string, unknown>>)[0];
    await client.runBatch(BATCH);
    expect(runs(0)?.base_etag).toBeUndefined();
    const second = await client.runBatch(BATCH);
    expect(runs(1)?.base_etag).toBe('a'.repeat(32));
    expect(second.results[0]).toEqual({
      script_id: 'builtin:ema',
      etag: 'b'.repeat(32),
      result: {kind: 'indicator', plots: [{name: 'EMA', points: [1, 2]}]},
    });
    expect(result.plots[0]?.points).toEqual([1]);
    // A patch that does not fit becomes that study's error; nothing is held.
    const third = await client.runBatch(BATCH);
    expect(runs(2)?.base_etag).toBe('b'.repeat(32));
    expect(third.results[0]?.error).toMatch('did not fit');
    await client.runBatch(BATCH);
    expect(runs(3)?.base_etag).toBeUndefined();
    // Other settings are another study and send no base.
    await client.runBatch({...BATCH, limit: 20}).catch(() => undefined);
    expect(runs(4)?.base_etag).toBeUndefined();
  });
});
