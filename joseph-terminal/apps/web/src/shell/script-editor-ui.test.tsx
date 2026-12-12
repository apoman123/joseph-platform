/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor shell around the code view: tabs and
 * their unsaved marker, problems and console from a failed run, the save
 * and run keys (save if needed, preview, update on chart), and Pine
 * scripts: created by language and role, checked as they are typed (with
 * codes), saved with `language: 'pine'` and run without the Python
 * runtime's simulation fields. The code view is a stand-in.
 */

import {
  ApiError,
  type ScriptResult,
  type ScriptVersion,
} from '@joseph/contracts';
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
import {PythonEditor, isDirty} from './python-editor';
import {pythonState} from './python-state';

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
 * Creates a runtime that behaves as if connected to the market engine.
 * @return Runtime whose script client each test mocks.
 */
function connectedRuntime(): TerminalRuntime {
  const runtime = createRuntime(() => [], DEMO);
  runtime.config = {...runtime.config, demo: false};
  return runtime;
}

/**
 * Builds a saved version of the default indicator tab.
 * @param source Saved source.
 * @param number Version number.
 * @return Version.
 */
function saved(source: string, number = 1): ScriptVersion {
  return {
    script_id: 'my-indicator',
    kind: 'indicator',
    name: 'My indicator',
    source,
    source_hash: `hash-${number}`,
    version: number,
    created_at_ms: 0,
    defaults: {length: 20},
    libraries: {},
    requests: {},
    overlay: true,
  };
}

/**
 * Mocks the script client of a runtime.
 * @param runtime Connected runtime.
 * @return The client's spies.
 */
function mockClient(runtime: TerminalRuntime) {
  const python = pythonState(runtime);
  vi.spyOn(python.client, 'list').mockResolvedValue({
    scripts: [],
    runtime_enabled: true,
  });
  vi.spyOn(python.client, 'alerts').mockResolvedValue([]);
  vi.spyOn(
    runtime.clients.strategy,
    'listAlertSubscriptions'
  ).mockResolvedValue({subscriptions: [], configured_channels: []});
  return {
    save: vi
      .spyOn(python.client, 'save')
      .mockImplementation(async body => saved(body.source)),
    run: vi.spyOn(python.client, 'run'),
    validate: vi.spyOn(python.client, 'validate'),
  };
}

/** A failed run's error body with a diagnostic and printed output. */
const FAILED = new ApiError(422, {
  code: 'VALIDATION_FAILED',
  message: 'ValueError: boom',
  trace_id: 't',
  retryable: false,
  field_errors: [],
  diagnostics: [
    {
      severity: 'error',
      message: 'ValueError: boom',
      line: 7,
      column: 9,
      end_line: 7,
      end_column: 20,
      code: 'ValueError',
    },
  ],
  console: {lines: ['bar 1', 'bar 2'], truncated: true},
});

beforeEach(() => void localStorage.clear());

describe('script editor', () => {
  it('shows a failed validation as problems with marked lines', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    client.validate.mockRejectedValue(FAILED);
    render(<PythonEditor runtime={runtime} />);
    fireEvent.click(await screen.findByRole('button', {name: 'Validate'}));
    const problems = await screen.findByRole('region', {name: 'Problems'});
    expect(problems).toHaveTextContent(
      'Error · Line 7, Col 9: ValueError: boom'
    );
    expect(await screen.findByTestId('marked-lines')).toHaveTextContent('7');
    const console = screen.getByRole('region', {name: 'Console'});
    expect(console).toHaveTextContent('bar 1');
    expect(console).toHaveTextContent('Output truncated');
    expect(screen.getByRole('alert')).toHaveTextContent('ValueError: boom');
  });

  it('saves with the save key and runs, then updates the chart', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    const result = {
      plots: [],
      console: {lines: ['hello'], truncated: false},
    } as unknown as ScriptResult;
    client.run.mockResolvedValue(result);
    render(<PythonEditor runtime={runtime} />);
    const source = await screen.findByLabelText('Python source');
    expect(screen.getByTestId('save-state')).toHaveTextContent('Not saved');
    fireEvent.click(screen.getByRole('button', {name: 'Stub save key'}));
    await waitFor(() => void expect(client.save).toHaveBeenCalledTimes(1));
    await waitFor(
      () =>
        void expect(screen.getByTestId('save-state')).toHaveTextContent(
          'Saved v1'
        )
    );
    fireEvent.change(source, {target: {value: '# edited\n'}});
    expect(screen.getByTestId('save-state')).toHaveTextContent(
      'Unsaved changes'
    );
    expect(
      within(
        screen.getByRole('tablist', {name: 'Open scripts'})
      ).getByLabelText('unsaved')
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', {name: 'Stub run key'}));
    await waitFor(() => void expect(client.run).toHaveBeenCalled());
    expect(client.save).toHaveBeenCalledTimes(2);
    expect(
      await screen.findByRole('region', {name: 'Console'})
    ).toHaveTextContent('hello');
    const chart = activeChart(runtime.workspace.get());
    expect(chart.studies.map(study => study.study_id)).toContain(
      'my-indicator'
    );
    expect(screen.getByRole('button', {name: 'Update on chart'})).toBeVisible();
  });

  it('creates Pine scripts by language and role, checks them as typed and saves them as Pine', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    client.validate.mockImplementation(async body => {
      if (body.source.includes('ta.smaa')) {
        throw new ApiError(422, {
          code: 'VALIDATION_FAILED',
          message: 'Unknown function "ta.smaa".',
          trace_id: 't',
          retryable: false,
          field_errors: [],
          diagnostics: [
            {
              severity: 'error',
              message: 'Unknown function "ta.smaa".',
              line: 4,
              column: 11,
              code: 'PineCompileError',
            },
          ],
        });
      }
      return {
        valid: true,
        kind: body.kind,
        executed: false,
        language: 'pine',
        declaration: {
          kind: 'indicator',
          version: 6,
          title: 'Checked title',
          short_title: '',
          overlay: true,
          format: 'price',
        },
        inputs: {},
        diagnostics: [
          {
            severity: 'warning',
            message: 'The inline input title is not shown.',
            line: 3,
            column: 1,
            code: 'CW10026',
          },
        ],
      };
    });
    client.save.mockImplementation(async body => ({
      ...saved(body.source),
      script_id: body.script_id,
      kind: body.kind,
      name: 'Checked title',
      language: 'pine',
    }));
    render(<PythonEditor runtime={runtime} />);
    fireEvent.change(
      await screen.findByRole('combobox', {name: 'New script language'}),
      {target: {value: 'pine'}}
    );
    fireEvent.click(screen.getByRole('button', {name: 'New library'}));
    expect((await screen.findByLabelText('Pine source')).textContent).toContain(
      'library("MyLibrary")'
    );
    fireEvent.click(screen.getByRole('button', {name: 'New indicator'}));
    const source = await screen.findByLabelText('Pine source');
    expect(source.textContent).toContain('indicator("My Pine indicator"');
    expect(screen.getByTestId('pine-note')).toBeVisible();
    expect(screen.getByRole('navigation', {name: 'Outline'})).toHaveTextContent(
      'indicator: My Pine indicator'
    );
    // The template is checked; its warning shows with its code.
    await waitFor(() => void expect(client.validate).toHaveBeenCalled());
    expect(client.validate.mock.calls[0]?.[0]).toMatchObject({
      language: 'pine',
      kind: 'indicator',
      script_id: 'my-pine-indicator',
    });
    expect(client.validate.mock.calls[0]?.[0]).not.toHaveProperty('requests');
    expect(
      await screen.findByRole('region', {name: 'Problems'})
    ).toHaveTextContent(
      'Warning · Line 3, Col 1: The inline input title is not shown. (CW10026)'
    );
    expect(screen.getByTestId('check-state')).toHaveTextContent('1 warning');
    expect(screen.getByLabelText('Name')).toHaveValue('Checked title');
    // A typo is marked as typed, and the fix clears it.
    fireEvent.change(source, {
      target: {
        value:
          '//@version=6\nindicator("X")\nlength = 3\nx = ta.smaa(close, length)\n',
      },
    });
    expect(
      await screen.findByText(/Line 4, Col 11: Unknown function "ta.smaa"/)
    ).toBeVisible();
    expect(screen.getByTestId('marked-lines')).toHaveTextContent('4');
    expect(screen.getByTestId('check-state')).toHaveTextContent('1 error');
    fireEvent.change(source, {
      target: {
        value:
          '//@version=6\nindicator("X")\nlength = 3\nx = ta.sma(close, length)\n',
      },
    });
    await waitFor(
      () =>
        void expect(screen.getByTestId('check-state')).toHaveTextContent(
          '1 warning'
        )
    );
    expect(screen.queryByLabelText('Default inputs (JSON)')).toBeNull();
    fireEvent.click(screen.getByRole('button', {name: 'Stub save key'}));
    await waitFor(() => void expect(client.save).toHaveBeenCalledTimes(1));
    expect(client.save.mock.calls[0]?.[0]).toMatchObject({
      language: 'pine',
      script_id: 'my-pine-indicator',
    });
    await waitFor(
      () =>
        void expect(screen.getByTestId('save-state')).toHaveTextContent(
          'Saved v1'
        )
    );
    expect(screen.getAllByRole('tab')).toHaveLength(3);
    fireEvent.click(screen.getByRole('button', {name: 'Close Checked title'}));
    expect(screen.getAllByRole('tab')).toHaveLength(2);
  });

  it('runs a Pine study without the Python runtime and without Python simulation fields', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    vi.spyOn(pythonState(runtime).client, 'list').mockResolvedValue({
      scripts: [],
      runtime_enabled: false,
    });
    client.validate.mockResolvedValue({
      valid: true,
      kind: 'strategy',
      executed: false,
      language: 'pine',
    });
    client.save.mockImplementation(async body => ({
      ...saved(body.source),
      script_id: body.script_id,
      kind: body.kind,
      language: 'pine',
    }));
    client.run.mockResolvedValue({
      plots: [],
      metrics: {},
      fills: [],
      console: null,
    } as unknown as ScriptResult);
    render(<PythonEditor runtime={runtime} />);
    fireEvent.change(
      await screen.findByRole('combobox', {name: 'New script language'}),
      {target: {value: 'pine'}}
    );
    fireEvent.click(screen.getByRole('button', {name: 'New strategy'}));
    expect((await screen.findByLabelText('Pine source')).textContent).toContain(
      'strategy("My Pine strategy"'
    );
    // Strategy properties belong to the strategy's own dialog.
    expect(screen.queryByLabelText('Initial equity')).toBeNull();
    fireEvent.click(screen.getByRole('button', {name: 'Stub run key'}));
    await waitFor(() => void expect(client.run).toHaveBeenCalled());
    const body = client.run.mock.calls[0]?.[1];
    expect(body).not.toHaveProperty('initial_equity');
    expect(body).not.toHaveProperty('commission_bps');
  });

  it('runs a non-strategy script without backtest settings', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    client.run.mockResolvedValue({
      plots: [],
      console: {lines: [], truncated: false},
    } as unknown as ScriptResult);
    render(<PythonEditor runtime={runtime} />);
    // Wait for the editor and the script catalog so the run is not gated by
    // the (async) Python runner availability.
    await waitFor(
      () =>
        void expect(
          screen.getByRole('button', {name: 'Preview on closed bars'})
        ).toBeEnabled()
    );
    // The default tab is a Python indicator: no backtest controls exist.
    expect(screen.queryByLabelText('Initial equity')).toBeNull();
    fireEvent.click(screen.getByRole('button', {name: 'Stub run key'}));
    await waitFor(() => void expect(client.run).toHaveBeenCalled());
    const body = client.run.mock.calls[0]?.[1];
    expect(body).not.toHaveProperty('initial_equity');
    expect(body).not.toHaveProperty('commission_bps');
    expect(body).not.toHaveProperty('slippage_bps');
  });

  it('opens saved Pine versions in Pine tabs and loads earlier ones', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    client.validate.mockResolvedValue({
      valid: true,
      kind: 'indicator',
      executed: false,
      language: 'pine',
    });
    const pine = (number: number): ScriptVersion => ({
      ...saved(`//@version=6\nindicator("Bands v${number}")\n`, number),
      script_id: 'bands',
      name: 'Bands',
      language: 'pine',
    });
    const get = vi
      .spyOn(pythonState(runtime).client, 'get')
      .mockImplementation(async (_id, number) => pine(number));
    render(<PythonEditor runtime={runtime} />);
    act(() => void pythonState(runtime).editing.set(pine(3)));
    const source = await screen.findByLabelText('Pine source');
    expect(source).toHaveValue('//@version=6\nindicator("Bands v3")\n');
    expect(screen.getByTestId('save-state')).toHaveTextContent('Saved v3');
    fireEvent.change(screen.getByRole('spinbutton', {name: 'Version'}), {
      target: {value: '2'},
    });
    fireEvent.click(screen.getByRole('button', {name: 'Load version'}));
    await waitFor(() => void expect(get).toHaveBeenCalledWith('bands', 2));
    expect(await screen.findByLabelText('Pine source')).toHaveValue(
      '//@version=6\nindicator("Bands v2")\n'
    );
    expect(screen.getAllByRole('tab')).toHaveLength(2);
  });

  it('treats settings that do not parse as unsaved', () => {
    const version = saved('x');
    expect(
      isDirty({
        id: 't',
        language: 'python',
        kind: 'indicator',
        slug: 'my-indicator',
        name: 'My indicator',
        source: 'x',
        defaults: '{"length": 20}',
        libraries: '{}',
        requests: '{}',
        overlay: true,
        saved: version,
        selectedVersion: 1,
        diagnostics: [],
        console: null,
        check: 'idle',
      })
    ).toBe(false);
    expect(
      isDirty({
        id: 't',
        language: 'python',
        kind: 'indicator',
        slug: 'my-indicator',
        name: 'My indicator',
        source: 'x',
        defaults: '{',
        libraries: '{}',
        requests: '{}',
        overlay: true,
        saved: version,
        selectedVersion: 1,
        diagnostics: [],
        console: null,
        check: 'idle',
      })
    ).toBe(true);
  });
});
