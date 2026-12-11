/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Symbol search: the engine's order, highlights, recents,
 * keyboard navigation, prices, the watchlist star and the
 * `symbol.search.open` command.
 */

import {MemoryStorage} from '@joseph/feature-registry';
import {DEMO_INSTRUMENT_SPECS, demoInstrument} from '@joseph/mock-provider';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {activeChart} from '@joseph/terminal-shell';
import {
  RECENTS_KEY,
  SYMBOL_SEARCH_COMMAND,
  highlightText,
  rankInstruments,
  readRecents,
  rememberRecent,
  searchCommandText,
} from './instrument-selector';
import {RuntimeProvider} from './runtime-context';
import {TopBar} from './top-bar';

/** Terminal configuration of a DEMO runtime. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** DEMO instruments at a fixed time. */
const INSTRUMENTS = DEMO_INSTRUMENT_SPECS.map(spec =>
  demoInstrument(spec, Date.UTC(2026, 10, 23, 15))
);

/**
 * Returns the DEMO instrument with an id.
 * @param id Instrument id.
 * @return Instrument.
 * @throws Error when the DEMO venue has no such instrument.
 */
function demo(id: string) {
  const found = INSTRUMENTS.find(item => item.instrument_id === id);
  if (!found) throw new Error(`no DEMO instrument ${id}`);
  return found;
}

/**
 * Builds a DEMO runtime with every feature active.
 * @return Runtime.
 */
async function demoRuntime(): Promise<TerminalRuntime> {
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Renders the top bar and opens the symbol search.
 * @param runtime Runtime.
 * @return The results listbox.
 */
async function openSearch(runtime: TerminalRuntime): Promise<HTMLElement> {
  render(
    <RuntimeProvider runtime={runtime}>
      <TopBar />
    </RuntimeProvider>
  );
  fireEvent.click(screen.getByTestId('instrument-selector'));
  return screen.findByRole('listbox', {name: 'Instruments'});
}

describe('symbol search helpers', () => {
  it('keeps the engine order and appends listing name matches', () => {
    const eth = demo('mock:perp:ETHUSD');
    const btc = demo('mock:perp:BTCUSD');
    const acme = demo('mock:stock:ACME');
    expect(
      rankInstruments([eth, btc, eth], [acme], 'acme', 'all').map(
        item => item.instrument_id
      )
    ).toEqual(['mock:perp:ETHUSD', 'mock:perp:BTCUSD', 'mock:stock:ACME']);
    expect(rankInstruments([eth, acme], [], '', 'us')).toEqual([acme]);
  });

  it('wraps highlighted code points in marks', () => {
    const {container} = render(
      <p>{highlightText('Itaú Unibanco', [[0, 4]])}</p>
    );
    expect(container.querySelector('mark')?.textContent).toBe('Itaú');
    expect(container.textContent).toBe('Itaú Unibanco');
    const clipped = render(<p>{highlightText('BTC', [[1, 9]])}</p>);
    expect(clipped.container.querySelector('mark')?.textContent).toBe('TC');
    expect(highlightText('BTC', undefined)).toBe('BTC');
  });

  it('remembers twenty recent picks, newest first', () => {
    const storage = new MemoryStorage();
    expect(readRecents(storage)).toEqual([]);
    for (const spec of INSTRUMENTS) {
      rememberRecent(storage, spec);
    }
    rememberRecent(storage, demo('mock:perp:BTCUSD'));
    const recents = readRecents(storage);
    expect(recents[0]?.instrument_id).toBe('mock:perp:BTCUSD');
    expect(new Set(recents.map(item => item.instrument_id)).size).toBe(
      recents.length
    );
    expect(recents.length).toBeLessThanOrEqual(20);
    storage.setItem(RECENTS_KEY, '{broken');
    expect(readRecents(storage)).toEqual([]);
  });

  it('reads the initial text of a search request', () => {
    expect(searchCommandText('b')).toBe('b');
    expect(searchCommandText({text: 'e'})).toBe('e');
    expect(searchCommandText({key: 's'})).toBe('s');
    expect(searchCommandText(undefined)).toBe('');
  });
});

describe('symbol search box', () => {
  it('moves with the arrow keys and opens the row with Enter', async () => {
    const runtime = await demoRuntime();
    const listbox = await openSearch(runtime);
    const box = screen.getByRole('combobox', {name: 'Search instruments'});
    fireEvent.change(box, {target: {value: 'usd'}});
    await waitFor(
      () =>
        void expect(
          within(listbox).getAllByRole('option').length
        ).toBeGreaterThan(1)
    );
    const options = within(listbox).getAllByRole('option');
    expect(options[0]).toHaveAttribute('aria-selected', 'true');
    fireEvent.keyDown(box, {key: 'ArrowDown'});
    const second = within(listbox).getAllByRole('option')[1];
    expect(second).toHaveAttribute('aria-selected', 'true');
    expect(box).toHaveAttribute('aria-activedescendant', second?.id);
    const picked = second?.dataset.testid?.replace('instrument-option-', '');
    fireEvent.keyDown(box, {key: 'Enter'});
    expect(activeChart(runtime.workspace.get()).instrument_id).toBe(picked);
    expect(readRecents(runtime.storage)[0]?.instrument_id).toBe(picked);
  });

  it('highlights matches and shows prices', async () => {
    const runtime = await demoRuntime();
    const listbox = await openSearch(runtime);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'eth'},
    });
    const option = await within(listbox).findByTestId(
      'instrument-option-mock:perp:ETHUSD'
    );
    await waitFor(
      () => void expect(option.querySelector('mark')).not.toBeNull()
    );
    await waitFor(
      () =>
        void expect(
          within(option).getByTestId('instrument-quote').textContent
        ).toMatch(/%/)
    );
  });

  it('stars a result into the open watchlist', async () => {
    const runtime = await demoRuntime();
    await waitFor(
      () =>
        void expect(runtime.activeWatchlist.get().watchlistId).not.toBe(null)
    );
    const listbox = await openSearch(runtime);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'acme'},
    });
    const star = await within(listbox).findByTestId(
      'instrument-star-mock:stock:ACME'
    );
    expect(star).toHaveAttribute('aria-pressed', 'false');
    fireEvent.click(star);
    await waitFor(
      () =>
        void expect(runtime.activeWatchlist.get().instrumentIds).toContain(
          'mock:stock:ACME'
        )
    );
    await waitFor(
      () => void expect(star).toHaveAttribute('aria-pressed', 'true')
    );
    fireEvent.keyDown(screen.getByLabelText('Search instruments'), {
      key: 'Enter',
      shiftKey: true,
    });
    await waitFor(
      () =>
        void expect(runtime.activeWatchlist.get().instrumentIds).not.toContain(
          'mock:stock:ACME'
        )
    );
  });

  it('opens with the text of the symbol.search.open command', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    await act(() => runtime.commands.execute(SYMBOL_SEARCH_COMMAND, 'e'));
    const box = await screen.findByLabelText('Search instruments');
    expect(box).toHaveValue('e');
    expect(box).toHaveFocus();
  });
});
