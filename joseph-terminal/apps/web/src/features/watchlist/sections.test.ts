/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the pure section edits, the change column and the
 * watchlist book's revision handling.
 */

import type {WatchlistSection} from '@joseph/contracts';
import {DemoWatchlistsClient} from '@joseph/mock-provider';
import {describe, expect, it} from 'vitest';
import {WatchlistBook} from './book';
import {absoluteChange, formatCompactNumber} from './columns';
import {
  addSection,
  clearSections,
  moveInstrument,
  nextSectionId,
  removeSection,
  renameSection,
  stepInstrument,
  toggleSection,
} from './sections';

/**
 * Builds a section.
 * @param id Section id.
 * @param title Title.
 * @param ids Instruments.
 * @return Section.
 */
function section(id: string, title: string, ids: string[]): WatchlistSection {
  return {section_id: id, title, collapsed: false, instrument_ids: ids};
}

const SECTIONS: readonly WatchlistSection[] = [
  section('s1', '', ['a', 'b']),
  section('s2', 'Alts', ['c']),
];

/**
 * Lists the instruments of each section.
 * @param sections Sections.
 * @return Instrument ids per section.
 */
function ids(sections: readonly WatchlistSection[]): string[][] {
  return sections.map(s => s.instrument_ids);
}

describe('section edits', () => {
  it('moves rows within and between sections without changing the input', () => {
    expect(ids(moveInstrument(SECTIONS, 'a', 's1', 1))).toEqual([
      ['b', 'a'],
      ['c'],
    ]);
    expect(ids(moveInstrument(SECTIONS, 'a', 's2', 0))).toEqual([
      ['b'],
      ['a', 'c'],
    ]);
    expect(ids(moveInstrument(SECTIONS, 'a', 's2', 99))).toEqual([
      ['b'],
      ['c', 'a'],
    ]);
    expect(ids(moveInstrument(SECTIONS, 'x', 's2', 0))).toEqual(ids(SECTIONS));
    expect(ids(SECTIONS)).toEqual([['a', 'b'], ['c']]);
  });

  it('steps rows across section edges', () => {
    expect(ids(stepInstrument(SECTIONS, 'b', 1))).toEqual([['a'], ['b', 'c']]);
    expect(ids(stepInstrument(SECTIONS, 'c', -1))).toEqual([
      ['a', 'b', 'c'],
      [],
    ]);
    expect(ids(stepInstrument(SECTIONS, 'a', -1))).toEqual(ids(SECTIONS));
  });

  it('adds, renames, folds, clears and removes sections', () => {
    const added = addSection(SECTIONS, ' Stocks ');
    expect(added[2]).toEqual(section('s3', 'Stocks', []));
    expect(nextSectionId([section('s2', 'x', [])])).toBe('s1');
    expect(renameSection(SECTIONS, 's2', 'Coins')[1]?.title).toBe('Coins');
    expect(toggleSection(SECTIONS, 's2')[1]?.collapsed).toBe(true);
    expect(ids(clearSections(SECTIONS))).toEqual([[], []]);
    expect(ids(removeSection(SECTIONS, 's2'))).toEqual([['a', 'b', 'c']]);
    expect(ids(removeSection(SECTIONS, 's1'))).toEqual([['a', 'b', 'c']]);
    expect(removeSection(SECTIONS, 's1')[0]?.title).toBe('Alts');
    expect(ids(removeSection([section('s1', '', ['a'])], 's1'))).toEqual([
      ['a'],
    ]);
  });
});

describe('change columns', () => {
  it('derives the price change from last and percent', () => {
    expect(absoluteChange('110', '10')).toBe('+10');
    expect(absoluteChange('90.00', '-10')).toBe('-10.00');
    expect(absoluteChange(null, '1')).toBeNull();
    expect(formatCompactNumber('65725')).toBe('65.7K');
    expect(formatCompactNumber('1250000000')).toBe('1.3B');
    expect(formatCompactNumber(null)).toBe('—');
  });
});

describe('WatchlistBook', () => {
  it('saves edits at the stored revision and reloads after a refusal', async () => {
    const client = new DemoWatchlistsClient();
    const book = new WatchlistBook(client, {legacyItems: ['mock:perp:BTCUSD']});
    await book.load();
    const first = book.active();
    expect(first?.revision).toBe(1);
    await book.edit(current => addSection(current, 'Alts'));
    expect(book.active()?.revision).toBe(2);
    // Another writer changes the list meanwhile.
    await client.replace(first?.watchlist_id ?? '', {name: 'Elsewhere'});
    await book.edit(current => addSection(current, 'Late'));
    expect(book.state.get().error).toMatch(/is at revision 3, not 2/);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(book.active()?.name).toBe('Elsewhere');
    expect(await book.toggle('mock:perp:ETHUSD')).toBe('added');
    expect(await book.toggle('mock:perp:ETHUSD')).toBe('removed');
  });
});
