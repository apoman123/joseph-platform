/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO watchlists client: the service rules,
 * messages and saving.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import {ApiError} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  DemoWatchlistsClient,
  type DemoWatchlistStorage,
} from './demo-watchlists-client';

const SCHEMAS = join(__dirname, '..', '..', '..', 'contracts', 'schemas');

/**
 * Validates a value against a contract definition.
 * @param def Definition name in `watchlist.schema.json`.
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
    `https://schemas.joseph.local/v1/watchlist.schema.json#/$defs/${def}`
  );
  return validate?.(value) ? '' : JSON.stringify(validate?.errors);
}

/**
 * Builds a client with a fixed clock and ids `wl_...01`, `wl_...02`, ...
 * @param storage Optional storage.
 * @return Client.
 */
function client(storage?: DemoWatchlistStorage): DemoWatchlistsClient {
  let next = 0;
  return new DemoWatchlistsClient({
    storage,
    now: () => 1_000,
    newId: () => `wl_${String(++next).padStart(16, '0')}`,
  });
}

/**
 * Returns the status and message of a rejected call.
 * @param promise Call.
 * @return `status message`.
 */
async function refusal(promise: Promise<unknown>): Promise<string> {
  try {
    await promise;
  } catch (error: unknown) {
    if (error instanceof ApiError) {
      return `${error.status} ${error.body.message}`;
    }
    throw error;
  }
  return 'resolved';
}

describe('DemoWatchlistsClient', () => {
  it('creates contract lists with an untitled first section', async () => {
    const lists = client();
    const created = await lists.create({name: '  Main '});
    expect(created).toMatchObject({
      watchlist_id: 'wl_0000000000000001',
      name: 'Main',
      revision: 1,
      sections: [
        {section_id: 's1', title: '', collapsed: false, instrument_ids: []},
      ],
    });
    expect(check('Watchlist', created)).toBe('');
    expect(check('WatchlistList', await lists.list())).toBe('');
  });

  it('assigns the smallest unused section ids', async () => {
    const created = await client().create({
      name: 'L',
      sections: [{}, {section_id: 's1', title: 'A'}, {title: 'B'}],
    });
    expect(created.sections.map(s => s.section_id)).toEqual(['s2', 's1', 's3']);
  });

  it('refuses broken rules with the service messages', async () => {
    const lists = client();
    expect(await refusal(lists.create({name: ' '}))).toBe(
      '422 name must have 1 to 64 characters'
    );
    expect(
      await refusal(lists.create({name: 'L', sections: [{}, {title: ''}]}))
    ).toBe(
      '422 sections[1].title is empty; only the first section may be untitled'
    );
    expect(
      await refusal(
        lists.create({
          name: 'L',
          sections: [{instrument_ids: ['mock:perp:BTCUSD', 'BTC']}],
        })
      )
    ).toBe(
      '422 sections[0].instrument_ids[1] is not an instrument id such as binance:perp:BTCUSDT'
    );
    expect(
      await refusal(
        lists.create({
          name: 'L',
          sections: [
            {instrument_ids: ['mock:perp:BTCUSD']},
            {title: 'X', instrument_ids: ['mock:perp:BTCUSD']},
          ],
        })
      )
    ).toBe('422 mock:perp:BTCUSD is listed twice');
    expect(
      await refusal(
        lists.create({
          name: 'L',
          sections: [{section_id: 'a'}, {section_id: 'a', title: 'B'}],
        })
      )
    ).toBe('422 section id a is used twice');
    expect(await refusal(lists.get('wl_missing'))).toBe(
      '404 unknown watchlist wl_missing'
    );
  });

  it('checks revisions and keeps sections on a rename', async () => {
    const lists = client();
    const created = await lists.create({
      name: 'L',
      sections: [{instrument_ids: ['mock:perp:BTCUSD']}],
    });
    const renamed = await lists.replace(created.watchlist_id, {
      name: 'Renamed',
      revision: 1,
    });
    expect(renamed.revision).toBe(2);
    expect(renamed.sections[0].instrument_ids).toEqual(['mock:perp:BTCUSD']);
    expect(
      await refusal(
        lists.replace(created.watchlist_id, {name: 'Again', revision: 1})
      )
    ).toBe(`409 watchlist ${created.watchlist_id} is at revision 2, not 1`);
  });

  it('adds and removes items idempotently', async () => {
    const lists = client();
    const {watchlist_id: id} = await lists.create({
      name: 'L',
      sections: [{}, {section_id: 'alts', title: 'Alts'}],
    });
    const added = await lists.addItem(id, {instrument_id: 'mock:perp:BTCUSD'});
    expect(added.revision).toBe(2);
    expect(added.sections[1]?.instrument_ids).toEqual(['mock:perp:BTCUSD']);
    const again = await lists.addItem(id, {
      instrument_id: 'mock:perp:BTCUSD',
      section_id: 's1',
    });
    expect(again.revision).toBe(2);
    expect(
      await refusal(
        lists.addItem(id, {instrument_id: 'mock:perp:ETHUSD', section_id: 'x'})
      )
    ).toBe(`404 watchlist ${id} has no section x`);
    expect(await refusal(lists.addItem(id, {instrument_id: 'ETH'}))).toBe(
      '422 instrument_id is not an instrument id such as binance:perp:BTCUSDT'
    );
    expect((await lists.removeItem(id, 'mock:perp:ETHUSD')).revision).toBe(2);
    const removed = await lists.removeItem(id, 'mock:perp:BTCUSD');
    expect(removed.revision).toBe(3);
    expect(removed.sections.flatMap(s => s.instrument_ids)).toEqual([]);
    await lists.remove(id);
    expect((await lists.list()).watchlists).toEqual([]);
  });

  it('saves to and reloads from the storage', async () => {
    const saved = new Map<string, string>();
    const storage: DemoWatchlistStorage = {
      getItem: key => saved.get(key) ?? null,
      setItem: (key, value) => void saved.set(key, value),
    };
    await client(storage).create({name: 'Kept'});
    const reloaded = await client(storage).list();
    expect(reloaded.watchlists.map(w => w.name)).toEqual(['Kept']);
  });
});
