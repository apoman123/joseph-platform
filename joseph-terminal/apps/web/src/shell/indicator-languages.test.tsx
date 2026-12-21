/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The indicator library's language badges and language
 * filter: catalog scripts badge the language their code runs in (Rust or
 * Python), the DEMO Pine samples badge Pine, an owned Pine version badges
 * Pine, and the filter narrows a category to one language. The filter also
 * always offers the languages its category can grow, so Pine stays
 * selectable - with an import-guiding empty state - even before any Pine
 * script exists. Adding a study still works the same way.
 */

import type {ScriptVersion} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import {describe, expect, it, vi} from 'vitest';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {IndicatorsButton} from './indicator-library';
import {pythonState} from './python-state';
import {RuntimeProvider} from './runtime-context';

/** Synthetic DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Renders a runtime's toolbar and opens its indicator library.
 * @param runtime Runtime whose library opens.
 * @return The open dialog and the rendered view.
 */
async function openLibrary(runtime: TerminalRuntime) {
  const view = render(
    <RuntimeProvider runtime={runtime}>
      <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
    </RuntimeProvider>
  );
  fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
  const dialog = await screen.findByRole('dialog', {name: 'Indicators'});
  return {view, dialog};
}

describe('indicator library languages', () => {
  it('badges catalog scripts and filters them by language', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const list = await runtime.clients.studies.catalog('indicator');
    const ema = list.scripts.find(script => script.script_id === 'builtin:ema');
    if (!ema) throw new Error('Missing EMA fixture');
    vi.spyOn(runtime.clients.studies, 'catalog').mockResolvedValue({
      scripts: [
        {
          ...ema,
          script_id: 'builtin:supertrend',
          title: 'Supertrend',
          short_title: 'ST',
          category: 'Trend',
          language: 'rust',
        },
        {
          ...ema,
          script_id: 'builtin:volume_delta',
          title: 'Volume delta',
          short_title: 'VD',
          category: 'Volume',
          language: 'python',
        },
      ],
      failures: [],
    });
    const {view, dialog} = await openLibrary(runtime);
    await waitFor(
      () =>
        void expect(
          within(dialog).getByTestId('add-study-builtin:supertrend')
        ).toBeVisible()
    );
    expect(
      within(dialog).getByTestId('add-study-builtin:volume_delta')
    ).toBeVisible();
    // The badges, not the language filter's options.
    const badges = () =>
      [...dialog.querySelectorAll('.indicator-library__badge')].map(
        badge => badge.textContent
      );
    expect(badges().sort()).toEqual(['Python', 'Rust']);
    const select = within(dialog).getByLabelText('Indicator language');
    fireEvent.change(select, {target: {value: 'rust'}});
    expect(
      within(dialog).getByTestId('add-study-builtin:supertrend')
    ).toBeVisible();
    expect(
      within(dialog).queryByTestId('add-study-builtin:volume_delta')
    ).toBeNull();
    expect(badges()).toEqual(['Rust']);
    // The study the filtered entry adds is unchanged by the badge.
    fireEvent.change(select, {target: {value: ''}});
    fireEvent.click(
      within(dialog).getByTestId('add-study-builtin:volume_delta')
    );
    expect(
      activeChart(runtime.workspace.get()).studies.map(study => study.script_id)
    ).toContain('builtin:volume_delta');
    view.unmount();
    runtime.flush();
  });

  it('badges the DEMO Pine samples and narrows Built-ins to them', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const {view, dialog} = await openLibrary(runtime);
    await waitFor(
      () =>
        void expect(
          within(dialog).getByTestId('add-study-demo:pine-ribbon')
        ).toBeVisible()
    );
    expect(
      within(dialog).getByTestId('add-study-demo:pine-oscillator')
    ).toBeVisible();
    const pineBadges = [
      ...dialog.querySelectorAll('.indicator-library__badge'),
    ].filter(badge => badge.textContent === 'Pine');
    expect(pineBadges).toHaveLength(2);
    const select = within(dialog).getByLabelText('Indicator language');
    fireEvent.change(select, {target: {value: 'pine'}});
    expect(
      within(dialog).getByTestId('add-study-demo:pine-ribbon')
    ).toBeVisible();
    expect(within(dialog).queryByTestId('add-study-builtin:ema')).toBeNull();
    view.unmount();
    runtime.flush();
  });

  it('badges an owned Pine script under My scripts', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const python = pythonState(runtime);
    const version: ScriptVersion = {
      script_id: 'ribbon',
      kind: 'indicator',
      name: 'Ribbon',
      source: '//@version=6\n',
      source_hash: 'hash',
      version: 1,
      created_at_ms: 0,
      language: 'pine',
    };
    vi.spyOn(python.client, 'list').mockResolvedValue({
      scripts: [version],
      runtime_enabled: true,
    });
    const {view, dialog} = await openLibrary(runtime);
    fireEvent.click(within(dialog).getByRole('tab', {name: 'My scripts'}));
    await within(dialog).findByText('Add Ribbon');
    // The language filter now offers Pine in every category, so scope the
    // badge check to the item badges - the dropdown option shares the label.
    const badges = [
      ...dialog.querySelectorAll('.indicator-library__badge'),
    ].map(badge => badge.textContent);
    expect(badges).toContain('Pine');
    expect(within(dialog).getByText('Add Ribbon')).toBeEnabled();
    view.unmount();
    runtime.flush();
  });

  it('offers Pine in Built-ins even before any Pine script exists', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const list = await runtime.clients.studies.catalog('indicator');
    const ema = list.scripts.find(script => script.script_id === 'builtin:ema');
    if (!ema) throw new Error('Missing EMA fixture');
    vi.spyOn(runtime.clients.studies, 'catalog').mockResolvedValue({
      scripts: [
        {
          ...ema,
          script_id: 'builtin:supertrend',
          title: 'Supertrend',
          short_title: 'ST',
          category: 'Trend',
          language: 'rust',
        },
      ],
      failures: [],
    });
    const {view, dialog} = await openLibrary(runtime);
    await waitFor(
      () =>
        void expect(
          within(dialog).getByTestId('add-study-builtin:supertrend')
        ).toBeVisible()
    );
    const select =
      within(dialog).getByLabelText<HTMLSelectElement>('Indicator language');
    expect([...select.options].map(option => option.value)).toEqual([
      '',
      'rust',
      'python',
      'pine',
    ]);
    fireEvent.change(select, {target: {value: 'pine'}});
    expect(
      await within(dialog).findByText(/PineScript runs from your own scripts/)
    ).toBeVisible();
    view.unmount();
    runtime.flush();
  });

  it('offers Python, Pine and Rust in an empty My scripts category', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const python = pythonState(runtime);
    vi.spyOn(python.client, 'list').mockResolvedValue({
      scripts: [],
      runtime_enabled: true,
    });
    const {view, dialog} = await openLibrary(runtime);
    fireEvent.click(within(dialog).getByRole('tab', {name: 'My scripts'}));
    const select =
      await within(dialog).findByLabelText<HTMLSelectElement>(
        'Indicator language'
      );
    expect([...select.options].map(option => option.value)).toEqual([
      '',
      'rust',
      'python',
      'pine',
    ]);
    fireEvent.change(select, {target: {value: 'pine'}});
    expect(
      await within(dialog).findByText(/No Pine scripts yet/)
    ).toBeVisible();
    fireEvent.change(select, {target: {value: 'rust'}});
    expect(
      await within(dialog).findByText(/No Rust scripts yet/)
    ).toBeVisible();
    view.unmount();
    runtime.flush();
  });
});
