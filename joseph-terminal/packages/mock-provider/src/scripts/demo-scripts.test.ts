/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO scripts client: the catalog mirrors the
 * engine's export, scans combine built-in filters with AND and report
 * missing data as unavailable, and alert jobs log only newly closed bars.
 */

import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import type {MarketSnapshot, ScanJob} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DemoMarketDataClient} from '../market';
import {demoAlertEvents} from './demo-alerts';
import {DemoUnavailable, demoFilter, type DemoBar} from './demo-filters';
import {PriceWatch, normalizeDecimal, priceSummary} from './demo-price-alerts';
import {DEMO_SCRIPT_CATALOG} from './demo-script-catalog';
import {DemoScriptsClient} from './demo-scripts-client';

const ARTIFACT = join(
  __dirname,
  '..',
  '..',
  '..',
  'contracts',
  'openapi',
  'builtin-script-catalog.json'
);

/**
 * Polls a DEMO scan until it finishes.
 * @param client Client.
 * @param job Submitted job.
 * @return Final job.
 */
async function finish(client: DemoScriptsClient, job: ScanJob) {
  for (let i = 0; i < 200; i++) {
    const next = await client.scanStatus(job.job_id);
    if (next.status !== 'running') return next;
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  throw new Error('scan did not finish');
}

/**
 * Builds closed bars from closes.
 * @param closes Closes.
 * @return Bars.
 */
function bars(closes: number[]): DemoBar[] {
  return closes.map(close => ({
    open: close,
    high: close,
    low: close,
    close,
    volume: 100,
  }));
}

describe('DEMO scripts client', () => {
  it('mirrors the engine built-in filter and alert catalog', () => {
    const exported = JSON.parse(readFileSync(ARTIFACT, 'utf8')) as {
      scripts: Array<Record<string, unknown>>;
    };
    expect(DEMO_SCRIPT_CATALOG.map(s => s.script_id)).toEqual(
      exported.scripts.map(s => s.script_id)
    );
    DEMO_SCRIPT_CATALOG.forEach((script, i) => {
      const engine = exported.scripts[i];
      expect(script.inputs).toEqual(engine?.inputs);
      expect(script.source_hash).toBe(engine?.source_hash);
      expect(script.title).toBe(engine?.title);
    });
  });

  it('scans built-in filters combined with AND on DEMO data', async () => {
    const client = new DemoScriptsClient({market: new DemoMarketDataClient()});
    const all = await finish(
      client,
      await client.screen({
        conditions: [
          {
            script_id: 'builtin:price',
            inputs: {operator: 'above', value: 0},
          },
        ],
      })
    );
    expect(all.status).toBe('complete');
    expect(all.matches?.length).toBeGreaterThan(3);
    const none = await finish(
      client,
      await client.screen({
        market_type: 'perp',
        conditions: [
          {script_id: 'builtin:price', inputs: {operator: 'above', value: 0}},
          {script_id: 'builtin:price', inputs: {operator: 'below', value: 0}},
        ],
      })
    );
    expect(none.matches).toEqual([]);
    expect(none.total).toBe(3);
    const missing = await finish(
      client,
      await client.screen({conditions: [{script_id: 'builtin:rsi-range'}]})
    );
    expect(missing.matches).toEqual([]);
    expect(missing.unavailable?.length).toBe(missing.total);
    const liquid = await finish(
      client,
      await client.screen({
        conditions: [{script_id: 'builtin:liquidity-qualification'}],
      })
    );
    expect(liquid.matches?.map(m => m.instrument_id)).toContain(
      'mock:perp:BTCUSD'
    );
    expect(liquid.matches?.map(m => m.instrument_id)).not.toContain(
      'mock:rate:UST10Y'
    );
    await expect(
      client.screen({conditions: [{script_id: 'my-filter'}]})
    ).rejects.toThrow(/market engine/);
    await expect(
      client.screen({
        conditions: [{script_id: 'builtin:price', inputs: {bogus: 1}}],
      })
    ).rejects.toThrow(/no input bogus/);
  });

  it('reports missing snapshot values as unavailable', async () => {
    const market = new DemoMarketDataClient();
    const snapshot: MarketSnapshot = {
      ...(await market.getSnapshot('mock:perp:BTCUSD')),
      change_24h_pct: null,
    };
    const [listed] = (await market.listInstruments({venue: 'mock'}))
      .instruments;
    if (!listed) throw new Error('no DEMO instrument');
    const ctx = {
      snapshot,
      instrument: listed,
      bars: [],
      book: null,
      nowMs: 0,
    };
    expect(() =>
      demoFilter('builtin:change', ctx, {operator: 'above', value: 0})
    ).toThrow(DemoUnavailable);
  });

  it('publishes the built-in alert events with the engine names', () => {
    const events = demoAlertEvents(
      'builtin:price-cross',
      bars([99, 100, 101, 102, 99]),
      {level: 100, condition: 'crossing'},
      'mock:perp:BTCUSD'
    );
    expect(events.map(e => [e.index, e.name])).toEqual([
      [2, 'crossing-up'],
      [4, 'crossing-down'],
    ]);
    expect(
      demoAlertEvents(
        'builtin:breakout',
        bars([5, 4, 3, 6, 2, 1]),
        {length: 3, extreme: 'either'},
        'x'
      ).map(e => e.name)
    ).toEqual(['new-high', 'new-low', 'new-low']);
  });

  it('logs alert jobs only for bars closing after they were saved', async () => {
    let now = Date.UTC(2026, 10, 2, 12, 0, 30);
    const market = new DemoMarketDataClient({now: () => now});
    const client = new DemoScriptsClient({market, now: () => now});
    const job = await client.saveAlert({
      script_id: 'builtin:channel',
      version: 0,
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1m',
      enabled: true,
      history_bars: 20,
      inputs: {lower: 0, upper: 1e12, condition: 'inside'},
    });
    expect(job.title).toBe('Price channel');
    expect(await client.alertLog()).toEqual([]);
    now += 3 * 60_000;
    const log = await client.alertLog();
    expect(log.length).toBeGreaterThanOrEqual(2);
    expect(log.every(s => s.kind === 'CUSTOM_ALERT')).toBe(true);
    expect(log.every(s => s.data_source === 'DEMO')).toBe(true);
    expect(log.every(s => typeof s.condition === 'string')).toBe(true);
    expect(await client.alertLog()).toEqual(log);
    expect((await client.alerts())[0]?.emitted).toBe(log.length);
    await expect(
      client.saveAlert({...job, script_id: 'mine', version: 1})
    ).rejects.toThrow(/market engine/);
    await client.deleteAlert(job.job_id);
    expect(await client.alerts()).toEqual([]);
  });

  it('validates price and script alerts like the engine', async () => {
    const now = Date.UTC(2026, 10, 2, 12, 0, 30);
    const market = new DemoMarketDataClient({now: () => now});
    const client = new DemoScriptsClient({market, now: () => now});
    const base = {instrument_id: 'mock:perp:BTCUSD', tf: '1m' as const};
    await expect(
      client.saveAlert({...base, condition: 'price'})
    ).rejects.toThrow('a price alert needs a price condition');
    await expect(
      client.saveAlert({
        ...base,
        condition: 'price',
        script_id: 'builtin:channel',
        price: {operator: 'crossing', value: '1'},
      })
    ).rejects.toThrow('a price alert takes no script, version or inputs');
    await expect(
      client.saveAlert({
        ...base,
        script_id: 'builtin:channel',
        price: {operator: 'crossing', value: '1'},
      })
    ).rejects.toThrow(
      'a script alert needs a script_id and no price condition'
    );
    await expect(
      client.saveAlert({
        ...base,
        condition: 'price',
        enabled: true,
        expires_ms: now - 1,
        price: {operator: 'crossing', value: '1'},
      })
    ).rejects.toThrow('expires_ms must be in the future');
    const job = await client.saveAlert({
      ...base,
      condition: 'price',
      price: {operator: 'crossing_up', value: '100.50', source: 'hl2'},
    });
    expect(job.title).toBe('HL2 crossing up 100.5');
    expect(job.state).toBe('active');
    expect(job.frequency).toBe('once_per_bar_close');
    expect(job.script_id).toBeNull();
  });

  it('triggers an only-once price alert once and expires jobs', async () => {
    let now = Date.UTC(2026, 10, 2, 12, 0, 30);
    const market = new DemoMarketDataClient({now: () => now});
    const client = new DemoScriptsClient({market, now: () => now});
    const once = await client.saveAlert({
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1m',
      condition: 'price',
      enabled: true,
      frequency: 'only_once',
      message: '{{ticker}} on {{exchange}} {{interval}}\nclose {{close}}',
      price: {operator: 'greater_than', value: '0'},
    });
    const expiring = await client.saveAlert({
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1m',
      condition: 'price',
      enabled: true,
      expires_ms: now + 60_000,
      price: {operator: 'greater_than', value: '0'},
    });
    now += 5 * 60_000;
    const log = await client.alertLog();
    const fired = log.filter(s => s.dedupe_key.includes(once.job_id));
    expect(fired).toHaveLength(1);
    expect(fired[0]?.message).toMatch(/^BTCUSD on MOCK 1m\nclose \d/);
    const jobs = await client.alerts();
    const stored = jobs.find(j => j.job_id === once.job_id);
    expect(stored?.state).toBe('triggered');
    expect(stored?.emitted).toBe(1);
    expect(stored?.last_fired_ms).toBe(now);
    expect(jobs.find(j => j.job_id === expiring.job_id)?.state).toBe('expired');
    now += 5 * 60_000;
    expect(
      (await client.alertLog()).filter(s => s.dedupe_key.includes(once.job_id))
    ).toHaveLength(1);
    const restarted = await client.saveAlert(
      {
        instrument_id: 'mock:perp:BTCUSD',
        tf: '1m',
        condition: 'price',
        enabled: true,
        frequency: 'only_once',
        price: {operator: 'greater_than', value: '0'},
      },
      once.job_id
    );
    expect(restarted.state).toBe('active');
    expect(restarted.emitted).toBe(0);
  });
});

describe('DEMO price alert rules', () => {
  it('needs the price to come from the other side to cross', () => {
    const watch = new PriceWatch();
    const fires = [101, 100, 101, 99, 100, 101].map(v =>
      watch.observe('crossing', v, 100)
    );
    expect(fires).toEqual([false, false, false, true, false, true]);
  });

  it('summarizes conditions and normalizes values', () => {
    expect(normalizeDecimal('100.500')).toBe('100.5');
    expect(normalizeDecimal('100.0')).toBe('100');
    expect(priceSummary({operator: 'less_than', value: '7'})).toBe(
      'Price less than 7'
    );
  });
});
