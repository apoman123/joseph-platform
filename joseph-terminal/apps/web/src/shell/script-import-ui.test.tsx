/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Importing script files from the indicator library, the
 * owned scripts it lists, settings built from declared inputs and editing
 * an imported script.
 */

import type {ScriptImportResult, ScriptVersion} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {IndicatorsButton} from './indicator-library';
import {
  IndicatorSettingsDialog,
  declaredInputs,
} from './indicator-settings-dialog';
import {PythonEditor, declaredFields} from './python-editor';
import {pythonState} from './python-state';
import {RuntimeProvider} from './runtime-context';
import {ownedStudy} from './study-catalog';

vi.mock('./editor/code-editor', () => import('./editor/code-editor-stub'));

/** Synthetic configuration; tests switch `demo` off to reach the mocks. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Builds an owned script version.
 * @param patch Fields that differ from a plain indicator.
 * @return Version.
 */
function version(patch: Partial<ScriptVersion>): ScriptVersion {
  return {
    script_id: 'band',
    kind: 'indicator',
    name: 'Band',
    source: 'from joseph_script import Indicator\n',
    source_hash: 'hash',
    version: 1,
    created_at_ms: 0,
    ...patch,
  };
}

/** Imported indicator declaring its inputs. */
const BAND = version({
  declared: true,
  short_title: 'BND',
  description: 'Price band around an average.',
  category: 'Volatility',
  module: 'pkg.band',
  modules: {'pkg': '', 'pkg.util': 'def mean(v):\n    return v\n'},
  defaults: {length: 20, mode: 'fast'},
  inputs: {
    length: {default: 20, title: 'Band length', minimum: 2, step: 1},
    mode: {default: 'fast', title: 'Mode', options: ['fast', 'slow']},
  },
});
/** Imported market filter. */
const SCREEN = version({
  script_id: 'liquid',
  kind: 'filter',
  name: 'Liquid names',
  declared: true,
});

/**
 * Creates a runtime that behaves as if connected to the market engine; the
 * owned-script client is mocked by each test.
 * @return Runtime with DEMO clients for everything else.
 */
function connectedRuntime(): TerminalRuntime {
  const runtime = createRuntime(() => [], DEMO);
  runtime.config = {...runtime.config, demo: false};
  return runtime;
}

/**
 * Builds a file the way a folder input reports it.
 * @param path Path relative to the chosen folder.
 * @param source File text.
 * @return File-like value with its relative path.
 */
function folderFile(path: string, source: string): File {
  const file = new File([source], path.split('/').at(-1) ?? path);
  Object.defineProperty(file, 'webkitRelativePath', {value: path});
  Object.defineProperty(file, 'text', {value: async () => source});
  return file;
}

beforeEach(() => void localStorage.clear());

describe('script import in the indicator library', () => {
  it('imports a folder, reports each script and lists it under My scripts', async () => {
    const runtime = connectedRuntime();
    const python = pythonState(runtime);
    const list = vi
      .spyOn(python.client, 'list')
      .mockResolvedValueOnce({scripts: [], runtime_enabled: true})
      .mockResolvedValue({scripts: [BAND, SCREEN], runtime_enabled: true});
    const result: ScriptImportResult = {
      files: 4,
      scripts: [
        {
          path: 'repo/pkg/band.py',
          kind: 'indicator',
          status: 'created',
          script_id: 'band',
          name: 'Band',
          version: 1,
          modules: 2,
          error: null,
        },
        {
          path: 'repo/pkg/liquid.py',
          kind: 'filter',
          status: 'unchanged',
          script_id: 'liquid',
          name: 'Liquid names',
          version: 1,
          modules: 0,
          error: null,
        },
        {
          path: 'repo/pkg/broken.py',
          kind: 'alert',
          status: 'failed',
          script_id: null,
          name: 'Broken',
          version: null,
          modules: 0,
          error: 'cannot import name missing',
        },
      ],
      skipped: [{path: 'repo/pkg/bad.py', reason: 'invalid Python at line 3'}],
    };
    const importScripts = vi
      .spyOn(python.client, 'importScripts')
      .mockResolvedValue(result);
    const notify = vi.spyOn(runtime.notifier, 'notify');
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
    const dialog = screen.getByRole('dialog', {name: 'Indicators'});
    const button = within(dialog).getByTestId('import-scripts');
    await waitFor(() => void expect(button).toBeEnabled());
    fireEvent.click(button);
    fireEvent.keyDown(dialog, {key: 'Escape'});
    expect(within(dialog).queryByRole('menu')).toBeNull();
    expect(button).toHaveFocus();
    fireEvent.click(button);
    const menu = within(dialog).getByRole('menu', {name: 'Import scripts'});
    const folder = within(dialog).getByTestId('import-folder-input');
    expect(folder).toHaveAttribute('webkitdirectory');
    const pick = vi.spyOn(folder, 'click').mockImplementation(() => undefined);
    fireEvent.click(
      within(menu).getByRole('menuitem', {name: /Choose folder/})
    );
    expect(pick).toHaveBeenCalled();
    fireEvent.change(folder, {
      target: {
        files: [
          folderFile('repo/pkg/__init__.py', ''),
          folderFile('repo/pkg/band.py', 'class Band: ...\n'),
          folderFile('repo/tests/test_band.py', 'assert True\n'),
          folderFile('repo/README.md', '# readme\n'),
        ],
      },
    });
    const report = await within(dialog).findByTestId('import-results');
    expect(importScripts).toHaveBeenCalledWith({
      files: [
        {path: 'repo/pkg/__init__.py', source: ''},
        {path: 'repo/pkg/band.py', source: 'class Band: ...\n'},
      ],
    });
    expect(report).toHaveTextContent('created');
    expect(report).toHaveTextContent('2 helper modules');
    expect(report).toHaveTextContent('cannot import name missing');
    expect(within(report).getByText('1 file skipped')).toBeInTheDocument();
    expect(report).toHaveTextContent('invalid Python at line 3');
    expect(
      within(dialog).getByRole('tab', {name: 'My scripts'})
    ).toHaveAttribute('aria-selected', 'true');
    expect(notify).toHaveBeenCalledWith(
      'Imported 2 scripts; 1 failed',
      'warning'
    );
    expect(
      await within(dialog).findByText('Filter · use it in the screener')
    ).toBeVisible();
    expect(list).toHaveBeenCalledTimes(2);
    expect(
      within(dialog).queryByRole('button', {name: 'Add Liquid names'})
    ).toBeNull();
    expect(
      within(dialog).getByRole('button', {name: 'Add Band'})
    ).toBeEnabled();
    expect(within(dialog).getAllByText('Imported')).toHaveLength(2);
    expect(within(dialog).getByText('BND')).toBeVisible();
    expect(
      within(dialog).getByText('Price band around an average.')
    ).toBeVisible();
    fireEvent.click(within(report).getByRole('button', {name: 'Dismiss'}));
    expect(within(dialog).queryByTestId('import-results')).toBeNull();
    fireEvent.change(
      within(dialog).getByRole('textbox', {name: 'Search indicators'}),
      {target: {value: 'volatility'}}
    );
    expect(within(dialog).queryByText('Liquid names')).toBeNull();
    expect(within(dialog).getByText('Band')).toBeVisible();
  });

  it('reports a refused selection without calling the engine', async () => {
    const runtime = connectedRuntime();
    const python = pythonState(runtime);
    vi.spyOn(python.client, 'list').mockResolvedValue({
      scripts: [],
      runtime_enabled: true,
    });
    const importScripts = vi.spyOn(python.client, 'importScripts');
    const notify = vi.spyOn(runtime.notifier, 'notify');
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
    fireEvent.change(screen.getByTestId('import-files-input'), {
      target: {files: [new File(['text'], 'notes.txt')]},
    });
    await waitFor(
      () =>
        void expect(notify).toHaveBeenCalledWith(
          'No Python script files found in the selection.',
          'error'
        )
    );
    expect(importScripts).not.toHaveBeenCalled();
  });

  it('disables import in DEMO mode and lists no scripts', async () => {
    const runtime = createRuntime(() => [], DEMO);
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
    const button = screen.getByTestId('import-scripts');
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute(
      'title',
      expect.stringContaining('needs the market engine')
    );
    fireEvent.click(screen.getByRole('tab', {name: 'My scripts'}));
    expect(
      await screen.findByText(
        'Indicators you write in the Python editor or import appear here.'
      )
    ).toBeVisible();
  });
});

describe('settings of an imported script', () => {
  it('builds the fields from the declared inputs of the pinned version', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    pythonState(runtime).catalog.set({scripts: [BAND], runtime_enabled: true});
    runtime.dispatch({type: 'addStudy', chartId, study: ownedStudy(BAND)});
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorSettingsDialog />
      </RuntimeProvider>
    );
    act(() => void runtime.indicatorSettings.set({chartId, studyId: 'band'}));
    const dialog = await screen.findByTestId('indicator-settings');
    expect(
      within(dialog).getByText('Price band around an average.')
    ).toBeVisible();
    const length = within(dialog).getByLabelText('Band length');
    expect(within(dialog).getByLabelText('Mode')).toHaveDisplayValue('fast');
    fireEvent.change(length, {target: {value: '1'}});
    fireEvent.click(within(dialog).getByTestId('indicator-settings-save'));
    expect(within(dialog).getByText('At least 2')).toBeVisible();
    fireEvent.change(length, {target: {value: '30'}});
    fireEvent.change(within(dialog).getByLabelText('Mode'), {
      target: {value: 'slow'},
    });
    fireEvent.click(within(dialog).getByTestId('indicator-settings-save'));
    expect(
      activeChart(runtime.workspace.get()).studies.find(
        study => study.study_id === 'band'
      )?.inputs
    ).toEqual({length: 30, mode: 'slow'});
  });

  it('completes declared inputs and keeps stored inputs without them', () => {
    expect(declaredInputs(undefined)).toBeNull();
    expect(declaredInputs({})).toBeNull();
    expect(declaredInputs({on: {default: true}})).toEqual({
      on: {
        default: true,
        title: '',
        minimum: null,
        maximum: null,
        options: null,
        step: null,
        group: '',
        tooltip: '',
      },
    });
  });
});

describe('editing an imported script', () => {
  it('keeps declarations and helper modules in the next version', async () => {
    const runtime = connectedRuntime();
    const python = pythonState(runtime);
    vi.spyOn(python.client, 'list').mockResolvedValue({
      scripts: [BAND],
      runtime_enabled: true,
    });
    vi.spyOn(python.client, 'alerts').mockResolvedValue([]);
    vi.spyOn(
      runtime.clients.strategy,
      'listAlertSubscriptions'
    ).mockResolvedValue({subscriptions: [], configured_channels: []});
    const save = vi
      .spyOn(python.client, 'save')
      .mockResolvedValue({...BAND, version: 2});
    python.editing.set(BAND);
    render(<PythonEditor runtime={runtime} />);
    expect(await screen.findByTestId('declared-note')).toHaveTextContent(
      'Helper modules bundled: pkg, pkg.util.'
    );
    expect(screen.getByLabelText('Default inputs (JSON)')).toHaveAttribute(
      'readonly'
    );
    expect(screen.getByLabelText('Name')).toHaveAttribute('readonly');
    fireEvent.change(await screen.findByLabelText('Python source'), {
      target: {value: `${BAND.source}# edited\n`},
    });
    fireEvent.click(screen.getByRole('button', {name: 'Save version'}));
    await waitFor(() => void expect(save).toHaveBeenCalled());
    expect(save.mock.calls[0]?.[0]).toMatchObject({
      script_id: 'band',
      expected_version: 1,
      declared: true,
      module: 'pkg.band',
      modules: BAND.modules,
      inputs: BAND.inputs,
      short_title: 'BND',
    });
  });

  it('carries nothing for undeclared fields', () => {
    expect(declaredFields(version({declared: true}))).toMatchObject({
      declared: true,
      modules: undefined,
    });
  });
});
