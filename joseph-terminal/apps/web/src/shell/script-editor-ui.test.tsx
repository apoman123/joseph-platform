/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor shell around the code view: tabs and
 * their unsaved marker, problems and console from a failed run, the save
 * and run keys (save if needed, preview, update on chart) and Pine tabs,
 * which edit but do not save or run yet. The code view is a stand-in.
 */

import {
  ApiError,
  type ScriptResult,
  type ScriptVersion,
} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {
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
    expect(problems).toHaveTextContent('Line 7, Col 9: ValueError: boom');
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

  it('opens Pine tabs that edit but do not save or run', async () => {
    const runtime = connectedRuntime();
    const client = mockClient(runtime);
    render(<PythonEditor runtime={runtime} />);
    fireEvent.click(
      await screen.findByRole('button', {name: 'New Pine script'})
    );
    expect((await screen.findByLabelText('Pine source')).textContent).toContain(
      '//@version=6'
    );
    expect(screen.getByTestId('pine-note')).toBeVisible();
    expect(screen.getByRole('button', {name: 'Save version'})).toBeDisabled();
    expect(screen.getByRole('navigation', {name: 'Outline'})).toHaveTextContent(
      'indicator: My Pine indicator'
    );
    fireEvent.click(screen.getByRole('button', {name: 'Stub save key'}));
    expect(
      await screen.findByText(/Pine scripts cannot be saved yet/)
    ).toBeVisible();
    expect(client.save).not.toHaveBeenCalled();
    expect(screen.getAllByRole('tab')).toHaveLength(2);
    fireEvent.click(
      screen.getByRole('button', {name: 'Close My Pine indicator'})
    );
    expect(screen.getAllByRole('tab')).toHaveLength(1);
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
      })
    ).toBe(true);
  });
});
