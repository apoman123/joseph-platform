/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Importing script files from the indicator library (Python
 * and Pine, in DEMO mode too, with collisions settled), the owned scripts
 * it lists, settings built from declared inputs (every Pine input kind)
 * and editing an imported script.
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
import {IndicatorSettingsDialog} from './indicator-settings-dialog';
import {declaredInputs} from './study-inputs';
import {PythonEditor, declaredFields} from './python-editor';
import {attachPython, pythonState} from './python-state';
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
          'No Python (.py) or Pine (.pine) script files found in the selection.',
          'error'
        )
    );
    expect(importScripts).not.toHaveBeenCalled();
  });

  it('imports .pine files in DEMO mode, libraries first, and lists them', async () => {
    const runtime = createRuntime(() => [], DEMO);
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
    const button = screen.getByTestId('import-scripts');
    expect(button).toBeEnabled();
    expect(button).toHaveAttribute(
      'title',
      expect.stringContaining('Python scripts need the market engine')
    );
    const importScripts = vi.spyOn(
      pythonState(runtime).client,
      'importScripts'
    );
    fireEvent.change(screen.getByTestId('import-files-input'), {
      target: {
        files: [
          folderFile(
            'Band_Width.pine',
            '//@version=6\nindicator("Band width")\nplot(ta.stdev(close, 20))\n'
          ),
          folderFile(
            'helpers.pine',
            '//@version=6\nlibrary("BandMath")\nexport half(float x) => x / 2\n'
          ),
          folderFile('band.py', 'class Band: ...\n'),
        ],
      },
    });
    await waitFor(() => void expect(importScripts).toHaveBeenCalled());
    expect(
      importScripts.mock.calls[0]?.[0].files.map(file => file.path)
    ).toEqual(['helpers.pine', 'Band_Width.pine']);
    const report = await screen.findByRole('region', {name: 'Import results'});
    expect(report).toHaveTextContent('helpers.pine');
    expect(report).toHaveTextContent('band.py');
    expect(report).toHaveTextContent('Python scripts need the market engine');
    const listed = await pythonState(runtime).client.list();
    expect(
      listed.scripts.map(script => [script.script_id, script.kind])
    ).toEqual([
      ['bandmath', 'library'],
      ['band-width', 'indicator'],
    ]);
    fireEvent.click(screen.getByRole('tab', {name: 'My scripts'}));
    expect((await screen.findAllByText('Band width')).length).toBeGreaterThan(
      0
    );
  });

  it('asks before an import adds versions to existing scripts', async () => {
    const runtime = connectedRuntime();
    const python = pythonState(runtime);
    const existing = version({
      script_id: 'band-width',
      language: 'pine',
      source: '//@version=6\nindicator("Band width")\n',
    });
    vi.spyOn(python.client, 'list').mockResolvedValue({
      scripts: [existing],
      runtime_enabled: true,
    });
    const importScripts = vi
      .spyOn(python.client, 'importScripts')
      .mockResolvedValue({scripts: [], skipped: [], files: 1});
    const confirm = vi.spyOn(window, 'confirm').mockReturnValue(false);
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorsButton chart={activeChart(runtime.workspace.get())} />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByRole('button', {name: 'Indicators'}));
    await waitFor(() => void expect(python.catalog.get()).not.toBeNull());
    const files = [
      folderFile('band_width.pine', '//@version=6\nindicator("New")\n'),
      folderFile('Band-Width.pine', '//@version=6\nindicator("Twin")\n'),
      folderFile('other.pine', '//@version=6\nindicator("Other")\n'),
    ];
    fireEvent.change(screen.getByTestId('import-files-input'), {
      target: {files},
    });
    await waitFor(() => void expect(importScripts).toHaveBeenCalledTimes(1));
    expect(confirm.mock.calls[0]?.[0]).toContain('band-width');
    // Cancel keeps the existing script; the twin file is left out anyway.
    expect(
      importScripts.mock.calls[0]?.[0].files.map(file => file.path)
    ).toEqual(['other.pine']);
    const report = await screen.findByRole('region', {name: 'Import results'});
    expect(report).toHaveTextContent('kept your script band-width');
    expect(report).toHaveTextContent('saves to script id band-width');
    confirm.mockReturnValue(true);
    fireEvent.change(screen.getByTestId('import-files-input'), {
      target: {files},
    });
    await waitFor(() => void expect(importScripts).toHaveBeenCalledTimes(2));
    expect(
      importScripts.mock.calls[1]?.[0].files.map(file => file.path)
    ).toEqual(['Band-Width.pine', 'other.pine']);
    confirm.mockRestore();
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

describe('settings of a Pine script', () => {
  it('renders every Pine input kind, rows and tooltips, and saves typed values', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    const pine = version({
      script_id: 'bands',
      name: 'Bands',
      language: 'pine',
      source: '//@version=6\nindicator("Bands")\n',
      defaults: {length: 20},
      inputs: {
        length: {
          default: 20,
          title: 'Length',
          minimum: 1,
          step: 1,
          type: 'int',
          inline: 'a',
          tooltip: 'Bars in the average.',
        },
        mult: {
          default: 2,
          title: 'Mult',
          step: 0.5,
          type: 'float',
          inline: 'a',
        },
        line: {default: '#2196F3FF', title: 'Line', type: 'color'},
        src: {
          default: 'close',
          title: 'Source',
          type: 'source',
          options: ['open', 'close'],
        },
        tf: {default: '', title: 'Timeframe', type: 'timeframe'},
        session: {default: '0930-1600', title: 'Session', type: 'session'},
        start: {default: 1_767_225_600_000, title: 'Start', type: 'time'},
        notes: {default: '', title: 'Notes', type: 'text_area'},
        mode: {
          default: 'Fast',
          title: 'Mode',
          type: 'enum',
          options: ['Fast', 'Slow'],
          confirm: true,
        },
      },
    });
    pythonState(runtime).catalog.set({scripts: [pine], runtime_enabled: false});
    // Adding a script with `confirm` inputs opens its settings.
    attachPython(runtime, activeChart(runtime.workspace.get()), pine);
    expect(runtime.indicatorSettings.get()).toEqual({
      chartId,
      studyId: 'bands',
    });
    render(
      <RuntimeProvider runtime={runtime}>
        <IndicatorSettingsDialog />
      </RuntimeProvider>
    );
    const dialog = await screen.findByTestId('indicator-settings');
    expect(within(dialog).getByTestId('confirm-inputs')).toBeVisible();
    const row = within(dialog).getByTestId('input-row');
    expect(within(row).getByLabelText('Length')).toHaveAttribute(
      'type',
      'number'
    );
    expect(within(row).getByLabelText('Mult')).toHaveAttribute('step', '0.5');
    expect(
      within(dialog).getByRole('img', {name: 'Bars in the average.'})
    ).toBeVisible();
    expect(within(dialog).getByLabelText('Source')).toHaveDisplayValue('close');
    expect(
      within(within(dialog).getByLabelText('Timeframe'))
        .getAllByRole('option')
        .map(option => option.textContent)
    ).toContain('Chart');
    expect(within(dialog).getByLabelText('Start')).toHaveValue(
      '2026-01-01T00:00'
    );
    expect(within(dialog).getByLabelText('Notes').tagName).toBe('TEXTAREA');
    fireEvent.change(within(dialog).getByLabelText('Session'), {
      target: {value: '9-5'},
    });
    fireEvent.click(within(dialog).getByTestId('indicator-settings-save'));
    expect(
      within(dialog).getByText('Use HHMM-HHMM, such as 0930-1600')
    ).toBeVisible();
    fireEvent.change(within(dialog).getByLabelText('Session'), {
      target: {value: '0800-1700'},
    });
    fireEvent.change(within(row).getByLabelText('Length'), {
      target: {value: '30'},
    });
    fireEvent.change(within(dialog).getByLabelText('Opacity of Line (%)'), {
      target: {value: '50'},
    });
    fireEvent.change(within(dialog).getByLabelText('Start'), {
      target: {value: '2026-01-01T09:30'},
    });
    fireEvent.change(within(dialog).getByLabelText('Mode'), {
      target: {value: 'Slow'},
    });
    fireEvent.click(within(dialog).getByTestId('indicator-settings-save'));
    expect(
      activeChart(runtime.workspace.get()).studies.find(
        study => study.study_id === 'bands'
      )?.inputs
    ).toEqual({
      length: 30,
      line: '#2196F380',
      session: '0800-1700',
      start: 1_767_259_800_000,
      mode: 'Slow',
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
