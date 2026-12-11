/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO Pine samples: listed in the DEMO catalog with their
 * source, run over DEMO candles into results that conform to the
 * `ScriptBatchResult` contract with the engine's Pine keys, and the
 * oscillator's runtime error reported with a `PineRuntimeError`
 * diagnostic.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import {describe, expect, it} from 'vitest';
import {DemoMarketDataClient} from './demo-market-client';
import {DEMO_PINE_OSCILLATOR, DEMO_PINE_RIBBON} from './demo-pine';
import {DemoStudyClient} from './demo-study-client';

const SCHEMA_DIR = join(__dirname, '..', '..', '..', 'contracts', 'schemas');
const BASE = 'https://schemas.joseph.local/v1/';
const NOW = Date.UTC(2026, 10, 20, 12, 7, 31, 400);
const studies = new DemoStudyClient(new DemoMarketDataClient({now: () => NOW}));

/**
 * Builds a validator for one contract definition.
 * @param def Definition name under `$defs` of the scripts schema.
 * @return Validation function.
 * @throws Error when the schema does not define `def`.
 */
function validator(def: string) {
  const ajv = new Ajv2020({strict: false, allErrors: true});
  addFormats(ajv);
  for (const name of readdirSync(SCHEMA_DIR)) {
    if (name.endsWith('.schema.json')) {
      ajv.addSchema(JSON.parse(readFileSync(join(SCHEMA_DIR, name), 'utf8')));
    }
  }
  const validate = ajv.getSchema(
    `${BASE}python-scripts.schema.json#/$defs/${def}`
  );
  if (!validate) throw new Error(`missing ${def}`);
  return validate;
}

describe('DEMO Pine samples', () => {
  it('are listed with their Pine source', async () => {
    const catalog = await studies.catalog('indicator');
    const ids = catalog.scripts.map(script => script.script_id);
    expect(ids).toContain(DEMO_PINE_RIBBON);
    expect(ids).toContain(DEMO_PINE_OSCILLATOR);
    const script = await studies.catalogScript(DEMO_PINE_RIBBON);
    expect(script.source).toContain('//@version=6');
    expect((await studies.catalogScript('builtin:ema')).source).toBeNull();
  });

  it('run into contract results with every Pine output kind', async () => {
    const answer = await studies.runBatch({
      instrument_id: 'mock:perp:BTCUSD',
      tf: '5m',
      limit: 300,
      include_open: true,
      runs: [{script_id: DEMO_PINE_RIBBON}, {script_id: DEMO_PINE_OSCILLATOR}],
    });
    const validate = validator('ScriptBatchResult');
    expect(validate(answer)).toBe(true);
    expect(validate.errors ?? []).toEqual([]);
    const [ribbon, oscillator] = answer.results.map(entry => entry.result);
    expect(ribbon?.overlay).toBe(true);
    expect(ribbon?.plot_styles?.['Fast']?.pine_style).toBe('line');
    expect(ribbon?.plot_styles?.['Trend']?.offset).toBe(2);
    expect(ribbon?.plot_styles?.['Cross up']?.display).toBe('data_window');
    const kinds = new Set(ribbon?.visuals?.map(visual => visual.kind));
    expect([...kinds].sort()).toEqual([
      'box',
      'fill',
      'label',
      'line',
      'table',
    ]);
    expect(
      new Set(ribbon?.bar_visuals?.map(visual => visual.kind)).has('bgcolor')
    ).toBe(true);
    const fill = ribbon?.visuals?.find(visual => visual.kind === 'fill');
    expect(Array.isArray(fill?.data.colors)).toBe(true);
    const table = ribbon?.visuals?.find(visual => visual.kind === 'table');
    expect(table?.data.merges).toEqual([[0, 0, 1, 0]]);
    expect(ribbon?.pine?.logs?.at(-1)?.level).toBe('info');
    expect(oscillator?.overlay).toBe(false);
    expect(oscillator?.plot_styles?.['Histogram']?.histbase).toBe(50);
    expect(
      oscillator?.visuals?.filter(visual => visual.kind === 'hline')
    ).toHaveLength(2);
    expect(oscillator?.plot_styles?.['Overbought']?.force_overlay).toBe(true);
  });

  it('report the oscillator runtime error with its source line', async () => {
    const answer = await studies.runBatch({
      instrument_id: 'mock:perp:BTCUSD',
      tf: '5m',
      limit: 100,
      runs: [
        {
          script_id: DEMO_PINE_OSCILLATOR,
          inputs: {fail_on_the_last_bar: true},
        },
      ],
    });
    const [entry] = answer.results;
    expect(entry?.result).toBeNull();
    expect(entry?.error).toBe(
      'Pine runtime error: Line 15, column 5: stopped on the last bar'
    );
    expect(entry?.diagnostics?.[0]).toMatchObject({
      code: 'PineRuntimeError',
      line: 15,
      message: 'stopped on the last bar',
    });
    expect(validator('ScriptBatchResult')(answer)).toBe(true);
  });
});
