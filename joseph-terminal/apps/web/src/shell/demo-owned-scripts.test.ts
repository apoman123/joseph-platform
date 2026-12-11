/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO owned-script store: Pine validation with
 * diagnostics, immutable versions with optimistic locking, `.pine` imports
 * (libraries first, unchanged and colliding files) and the refusals of
 * everything DEMO cannot do.
 */

import {ApiError} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DEMO_PYTHON, DEMO_RUN, DemoOwnedScripts} from './demo-owned-scripts';

/** A generic Pine study. */
const STUDY = `//@version=6
indicator("Smoothed close", overlay = true)
length = input.int(14, "Length", minval = 1)
plot(ta.ema(close, length), "EMA")
`;

/**
 * Returns the error a promise rejects with.
 * @param promise Promise expected to reject.
 * @return The API error.
 */
async function rejection(promise: Promise<unknown>): Promise<ApiError> {
  try {
    await promise;
  } catch (error) {
    if (error instanceof ApiError) return error;
    throw error;
  }
  throw new Error('expected a rejection');
}

describe('DEMO owned scripts', () => {
  it('validates Pine with the declaration and inputs, or diagnostics', async () => {
    const store = new DemoOwnedScripts(() => 5);
    const valid = await store.validate({
      script_id: 'smooth',
      kind: 'indicator',
      name: 'x',
      source: STUDY,
      language: 'pine',
    });
    expect(valid).toMatchObject({
      valid: true,
      executed: false,
      language: 'pine',
      declaration: {title: 'Smoothed close', overlay: true},
      inputs: {length: {default: 14, minimum: 1, type: 'int'}},
    });
    const error = await rejection(
      store.validate({
        script_id: 'smooth',
        kind: 'indicator',
        name: 'x',
        source: STUDY.replace('ta.ema', 'ta.emaa'),
        language: 'pine',
      })
    );
    expect(error.status).toBe(422);
    expect(error.body.diagnostics?.[0]).toMatchObject({
      line: 4,
      code: 'PineCompileError',
      message: 'Unknown function "ta.emaa".',
    });
    const python = await rejection(
      store.validate({
        script_id: 'p',
        kind: 'indicator',
        name: 'p',
        source: 'x = 1',
      })
    );
    expect(python.body.message).toBe(DEMO_PYTHON);
  });

  it('saves immutable versions named by the declaration', async () => {
    const store = new DemoOwnedScripts(() => 5);
    const first = await store.save({
      script_id: 'smooth',
      kind: 'indicator',
      name: 'ignored',
      source: STUDY,
      language: 'pine',
    });
    expect(first).toMatchObject({
      version: 1,
      name: 'Smoothed close',
      overlay: true,
      language: 'pine',
      defaults: {length: 14},
      created_at_ms: 5,
    });
    const stale = await rejection(
      store.save({
        script_id: 'smooth',
        kind: 'indicator',
        name: 'x',
        source: STUDY,
        language: 'pine',
      })
    );
    expect(stale.body.code).toBe('CONFLICT');
    const second = await store.save({
      script_id: 'smooth',
      kind: 'indicator',
      name: 'x',
      source: STUDY.replace('14', '21'),
      language: 'pine',
      expected_version: 1,
      defaults: {length: 30},
    });
    expect(second).toMatchObject({version: 2, defaults: {length: 30}});
    expect((await store.get('smooth', 1)).source).toBe(STUDY);
    expect((await store.list()).scripts).toEqual([second]);
    await store.archive('smooth');
    expect((await store.list()).scripts).toEqual([]);
  });

  it('imports .pine files: libraries first, unchanged and failed ones reported', async () => {
    const store = new DemoOwnedScripts(() => 5);
    const files = [
      {path: 'smooth.pine', source: STUDY},
      {
        path: 'lib/helpers.pine',
        source:
          '//@version=6\nlibrary("BandMath")\nexport half(float x) => x / 2\n',
      },
      {path: 'broken.pine', source: 'plot(close)\n'},
      {path: 'band.py', source: 'class Band: ...\n'},
    ] as const;
    const first = await store.importScripts({files: [...files]});
    expect(
      first.scripts.map(row => [row.path, row.status, row.script_id])
    ).toEqual([
      ['lib/helpers.pine', 'created', 'bandmath'],
      ['broken.pine', 'failed', 'broken'],
      ['smooth.pine', 'created', 'smooth'],
    ]);
    expect(first.skipped).toEqual([{path: 'band.py', reason: DEMO_PYTHON}]);
    const again = await store.importScripts({
      files: [
        {path: 'smooth.pine', source: STUDY},
        {path: 'lib/helpers.pine', source: files[1].source.replace('2', '4')},
      ],
    });
    expect(again.scripts.map(row => [row.path, row.status])).toEqual([
      ['lib/helpers.pine', 'updated'],
      ['smooth.pine', 'unchanged'],
    ]);
    const clash = await store.importScripts({
      files: [
        {
          path: 'smooth.pine',
          source: '//@version=6\nstrategy("S")\nplot(close)\n',
        },
      ],
    });
    expect(clash.scripts[0]).toMatchObject({
      status: 'failed',
      error: 'your indicator script smooth already uses this id',
    });
  });

  it('refuses runs, scans and alert jobs', async () => {
    const store = new DemoOwnedScripts();
    expect((await rejection(store.run())).body.message).toBe(DEMO_RUN);
    expect((await rejection(store.scan())).body.code).toBe('UNSUPPORTED');
    expect(await store.alerts()).toEqual([]);
  });
});
