/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO screener: the engine's arithmetic and
 * rules, screens over each universe kind, value columns, filters, cancel,
 * retry and saved setups.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import {ApiError, type ScreenInput, type ScreenJob} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DemoMarketDataClient, DemoStudyClient} from '../market';
import {DemoWatchlistsClient} from '../watchlists';
import {
  DAY_MS,
  KEEP,
  fixedSeries,
  monthsBack,
  passes,
  yearStart,
  type Series,
} from './demo-measure';
import {DEMO_PINE_CROSS, DEMO_PINE_SCREENER_ID} from './demo-pine-screener';
import {DemoScreenerClient} from './demo-screener-client';

const SCHEMAS = join(__dirname, '..', '..', '..', 'contracts', 'schemas');

/** 2026-01-01T00:00:00Z. */
const START = 1_767_225_600_000;

/** Fixed DEMO clock: 2026-12-10T15:00:00Z. */
const NOW = 1_796_914_800_000;

/**
 * Validates a value against a screener contract definition.
 * @param def Definition name in `screener.schema.json`.
 * @param value Value.
 * @return Error text, empty when valid.
 */
function check(def: string, value: unknown): string {
  const ajv = new Ajv2020({strict: false, allErrors: true});
  addFormats(ajv);
  for (const name of readdirSync(SCHEMAS)) {
    if (name.endsWith('.schema.json')) {
      ajv.addSchema(JSON.parse(readFileSync(join(SCHEMAS, name), 'utf8')));
    }
  }
  const validate = ajv.getSchema(
    `https://schemas.joseph.local/v1/screener.schema.json#/$defs/${def}`
  );
  return validate?.(value) ? '' : JSON.stringify(validate?.errors);
}

/**
 * Builds a client over DEMO data at a fixed clock.
 * @return Client and its watchlists.
 */
function setup(): {
  screener: DemoScreenerClient;
  watchlists: DemoWatchlistsClient;
} {
  const market = new DemoMarketDataClient({now: () => NOW});
  const watchlists = new DemoWatchlistsClient({now: () => NOW});
  let next = 0;
  const screener = new DemoScreenerClient({
    market,
    studies: new DemoStudyClient(market),
    watchlists,
    now: () => NOW,
    newId: kind =>
      kind === 'job'
        ? String(++next).padStart(32, '0')
        : `ss_${String(++next).padStart(16, '0')}`,
  });
  return {screener, watchlists};
}

/**
 * Runs a screen to its end.
 * @param screener Client.
 * @param input Screen.
 * @return The finished job.
 */
async function finish(
  screener: DemoScreenerClient,
  input: ScreenInput
): Promise<ScreenJob> {
  let job = await screener.run(input);
  for (let i = 0; i < 200; i += 1) {
    job = await screener.status(job.job_id);
    if (job.status !== 'pending' && job.status !== 'running') return job;
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  return job;
}

/**
 * Returns the status and message of a rejected call.
 * @param call Call.
 * @return `[status, message]`.
 */
async function refused(call: Promise<unknown>): Promise<[number, string]> {
  try {
    await call;
  } catch (err) {
    if (err instanceof ApiError) return [err.status, err.body?.message ?? ''];
    throw err;
  }
  throw new Error('the call succeeded');
}

/**
 * Builds a series.
 * @param values Values, oldest first.
 * @param forming Whether the last is forming.
 * @return Series.
 */
function series(values: Array<number | null>, forming = false): Series {
  return {values, forming};
}

describe('DEMO screener arithmetic', () => {
  it('moves back calendar months and finds the year start', () => {
    expect(monthsBack(1_774_915_200_000, 1)).toBe(1_772_236_800_000);
    expect(monthsBack(1_711_843_200_000, 1)).toBe(1_709_164_800_000);
    expect(yearStart(START + 40 * DAY_MS)).toBe(START);
  });

  it('measures the fixed columns like the engine', () => {
    const bars = Array.from({length: 400}, (_, i) => ({
      time_ms: START - 380 * DAY_MS + i * DAY_MS,
      close: 100 + i,
      volume: 10 * (i + 1),
      is_final: true,
    }));
    const fixed = fixedSeries(bars);
    expect(fixed.price.values).toHaveLength(KEEP);
    expect(fixed.price.values.at(-1)).toBe(499);
    expect(fixed.change.values.at(-1)).toBe(1);
    expect(fixed.volume.values.at(-1)).toBe(4000);
    expect(fixed.perf_1w.values.at(-1)).toBeCloseTo(((499 - 492) / 492) * 100);
    expect(fixed.perf_ytd.values.at(-1)).toBeCloseTo(((499 - 479) / 479) * 100);
    expect(fixed.perf_1y.values.at(-1)).toBeCloseTo(((499 - 134) / 134) * 100);
  });

  it('evaluates comparisons and crosses', () => {
    const rsi = series([50, 58, 62, 64, 66]);
    expect(passes({op: 'above', value: 60}, rsi, null)).toBe(true);
    expect(passes({op: 'between', value: 60, value2: 70}, rsi, null)).toBe(
      true
    );
    expect(passes({op: 'crossed_above', value: 60}, rsi, null)).toBe(false);
    expect(passes({op: 'crossed_above', value: 60, within: 3}, rsi, null)).toBe(
      true
    );
    const forming = series([50, 55, 61], true);
    expect(passes({op: 'crossed_above', value: 60}, forming, null)).toBe(true);
    expect(
      passes({op: 'crossed_above', value: 60, closed: true}, forming, null)
    ).toBe(false);
    expect(
      passes({op: 'crossed_above'}, series([40, 48, 55]), series([45, 50, 52]))
    ).toBe(true);
  });
});

describe('DemoScreenerClient', () => {
  it('screens a preset with value columns and a Pine Screener column', async () => {
    const {screener} = setup();
    const job = await finish(screener, {
      universe: {kind: 'preset', preset_id: 'demo-perpetuals'},
      columns: [
        {column_id: 'rsi', script_id: 'builtin:rsi', tf: '1h'},
        {
          column_id: 'pine_ma',
          script_id: DEMO_PINE_SCREENER_ID,
          plot: 'RSI MA',
          tf: '1h',
        },
        {
          column_id: 'pine_up',
          script_id: DEMO_PINE_SCREENER_ID,
          alertcondition: DEMO_PINE_CROSS,
          tf: '1h',
        },
      ],
      filters: [{column: 'price', op: 'above', value: 0}],
    });
    expect(job.status).toBe('complete');
    expect(check('ScreenJob', job)).toBe('');
    expect(job.total).toBe(3);
    expect(job.rows?.map(row => row.instrument_id)).toEqual([
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
      'mock:perp:SOLUSD',
    ]);
    const [first] = job.rows ?? [];
    expect(typeof first?.values.rsi).toBe('number');
    expect(typeof first?.values.pine_ma).toBe('number');
    expect([0, 1]).toContain(first?.values.pine_up);
    expect(typeof first?.values.perf_1m).toBe('number');
    expect(job.columns?.[0]?.plots).toEqual(['RSI']);
  });

  it('keeps only rows that pass every filter', async () => {
    const {screener} = setup();
    const job = await finish(screener, {
      universe: {kind: 'venue', venue: 'mock', market_type: 'perp'},
      filters: [{column: 'price', op: 'above', value: 1000}],
    });
    expect(job.rows?.map(row => row.instrument_id)).toEqual([
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
    ]);
    expect(job.excluded).toBe(1);
  });

  it('screens a watchlist and reports unknown instruments', async () => {
    const {screener, watchlists} = setup();
    const list = await watchlists.create({
      name: 'Mixed',
      sections: [{instrument_ids: ['mock:perp:ETHUSD', 'binance:perp:XUSDT']}],
    });
    const job = await finish(screener, {
      universe: {kind: 'watchlist', watchlist_id: list.watchlist_id},
    });
    expect(job.rows?.map(row => row.instrument_id)).toEqual([
      'mock:perp:ETHUSD',
    ]);
    expect(job.unavailable).toEqual([
      {instrument_id: 'binance:perp:XUSDT', error: 'unknown instrument'},
    ]);
    const retried = await screener.retry(job.job_id);
    expect(retried.status).toBe('running');
    expect(retried.unavailable).toEqual([]);
    let done = retried;
    while (done.status === 'running') {
      await new Promise(resolve => setTimeout(resolve, 5));
      done = await screener.status(job.job_id);
    }
    expect(done.unavailable).toHaveLength(1);
    expect(done.scanned).toBe(2);
  });

  it('refuses broken screens with the engine messages', async () => {
    const {screener} = setup();
    expect(await refused(screener.run({universe: {kind: 'preset'}}))).toEqual([
      422,
      'a preset universe needs preset_id',
    ]);
    expect(
      await refused(
        screener.run({
          universe: {kind: 'preset', preset_id: 'demo-all'},
          filters: [{column: 'rsi', op: 'above', value: 1}],
        })
      )
    ).toEqual([422, 'filters[0] reads an unknown column rsi']);
    expect(
      await refused(
        screener.run({
          universe: {kind: 'preset', preset_id: 'demo-all'},
          filters: [{column: 'price', op: 'above', value: 1, within: 3}],
        })
      )
    ).toEqual([422, 'filters[0].within applies to crossed filters only']);
    expect(
      await refused(
        screener.run({universe: {kind: 'preset', preset_id: 'nope'}})
      )
    ).toEqual([404, 'unknown preset nope']);
    expect(
      await refused(
        screener.run({
          universe: {kind: 'preset', preset_id: 'demo-all'},
          columns: [{column_id: 'price', script_id: 'builtin:rsi'}],
        })
      )
    ).toEqual([422, 'columns[0].column_id price is a fixed column']);
  });

  it('cancels a running screen', async () => {
    const {screener} = setup();
    const job = await screener.run({
      universe: {kind: 'venue', venue: 'mock'},
    });
    const cancelled = await screener.cancel(job.job_id);
    expect(cancelled.status).toBe('cancelled');
    expect(await refused(screener.status('nope'))).toEqual([
      404,
      'unknown screen nope',
    ]);
  });

  it('describes column sources', async () => {
    const {screener} = setup();
    const pine = await screener.outputs(DEMO_PINE_SCREENER_ID);
    expect(pine.screener_plots).toEqual(['RSI', 'RSI MA']);
    expect(pine.alertconditions).toEqual([DEMO_PINE_CROSS]);
    expect(check('ScreenSourceOutputs', pine)).toBe('');
    const rsi = await screener.outputs('builtin:rsi');
    expect(rsi.inputs.length?.default).toBe(14);
    expect(check('ScreenPresetList', await screener.presets())).toBe('');
  });

  it('saves, replaces and deletes setups', async () => {
    const {screener} = setup();
    const screen: ScreenInput = {
      universe: {kind: 'preset', preset_id: 'demo-all'},
    };
    const created = await screener.createSetup({
      name: '  Movers ',
      screen,
      view: {sort_column: 'perf_1m'},
    });
    expect(created.name).toBe('Movers');
    expect(created.view.sort_descending).toBe(true);
    expect(check('ScreenerSetup', created)).toBe('');
    expect(
      await refused(
        screener.replaceSetup(created.setup_id, {
          name: 'X',
          screen,
          revision: 4,
        })
      )
    ).toEqual([
      409,
      `screener setup ${created.setup_id} is at revision 1, not 4`,
    ]);
    const renamed = await screener.replaceSetup(created.setup_id, {
      name: 'Renamed',
      screen,
      revision: 1,
    });
    expect(renamed.revision).toBe(2);
    expect(
      await refused(
        screener.createSetup({name: 'Y', screen, view: {hidden: ['rsi']}})
      )
    ).toEqual([422, 'view names an unknown column rsi']);
    await screener.removeSetup(created.setup_id);
    expect((await screener.listSetups()).setups).toEqual([]);
  });
});
