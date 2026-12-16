/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's role workflows: the market filter's
 * scan controls and progress, and the live alert subscriptions and jobs
 * of the active script. Every script call is spied on a DEMO runtime.
 */

import {
  type AlertJob,
  type AlertSubscription,
  type ScanJob,
  type ScriptVersion,
} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {useState, type ReactElement} from 'react';
import {fireEvent, render, screen, waitFor} from '@testing-library/react';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {createRuntime} from '../composition/runtime';
import {pythonState} from './python-state';
import {
  ScriptAlertsPanel,
  ScriptMarketFilterPanel,
  type ScriptAlertsPanelProps,
  type ScriptMarketFilterPanelProps,
} from './python-editor-workflows';

/** DEMO configuration; every script call the panel makes is spied on. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Builds a saved version the panels' ensureSaved returns.
 * @return Saved version.
 */
function savedVersion(): ScriptVersion {
  return {
    script_id: 'my-script',
    kind: 'filter',
    name: 'My script',
    source: '# script',
    source_hash: 'hash-1',
    version: 1,
    created_at_ms: 0,
  };
}

/**
 * Builds a scan job over the fields the panel renders.
 * @param overrides Fields replacing the defaults.
 * @return Scan job.
 */
function scanJob(overrides: Partial<ScanJob> = {}): ScanJob {
  return {
    job_id: 'scan-1',
    script_id: 'my-script',
    source_hash: 'hash-1',
    status: 'complete',
    version: 1,
    created_at_ms: 0,
    ...overrides,
  };
}

/**
 * Builds an owned alert job.
 * @param overrides Fields replacing the defaults.
 * @return Alert job.
 */
function alertJob(overrides: Partial<AlertJob> = {}): AlertJob {
  return {
    job_id: 'job-1',
    instrument_id: 'mock:perp:BTCUSD',
    tf: '5m',
    created_at_ms: 0,
    last_processed_ms: 0,
    ...overrides,
  };
}

/**
 * Builds an alert subscription on a delivery channel.
 * @param overrides Fields replacing the defaults.
 * @return Subscription.
 */
function subscription(
  overrides: Partial<AlertSubscription> = {}
): AlertSubscription {
  return {
    subscription_id: 'sub-1',
    channel: 'TELEGRAM',
    target: 'chat-42',
    kinds: [],
    min_severity: 'INFO',
    strategy_ids: [],
    enabled: true,
    ...overrides,
  };
}

/**
 * Runs editor work like the shell does, swallowing failures the test does
 * not assert on.
 * @param work Action.
 * @return Resolves after the action settles.
 */
async function settle(work: () => Promise<void>): Promise<void> {
  try {
    await work();
  } catch {
    // The shell reports failures; these tests assert settled work only.
  }
}

/**
 * Builds a run handler like the shell's, recording failures instead of
 * showing them.
 * @return The run handler and the list recording its failures.
 */
function recordingRun(): {
  failures: string[];
  run: (work: () => Promise<void>) => Promise<void>;
} {
  const failures: string[] = [];
  const run = async (work: () => Promise<void>): Promise<void> => {
    try {
      await work();
    } catch (error) {
      failures.push(error instanceof Error ? error.message : String(error));
    }
  };
  return {failures, run};
}

/**
 * Builds the market filter panel props over a fresh DEMO runtime.
 * @param overrides Props replacing the defaults.
 * @return Panel props; `runtime` and `state` stay reachable for spies and
 *     assertions.
 */
function marketProps(
  overrides: Partial<ScriptMarketFilterPanelProps> = {}
): ScriptMarketFilterPanelProps {
  const runtime = createRuntime(() => [], DEMO);
  return {
    busy: false,
    chart: activeChart(runtime.workspace.get()),
    defaults: '{"minimum_price": 10}',
    ensureSaved: savedVersion,
    history: 0,
    market: 'nasdaq',
    marketType: 'stock',
    maximum: 100,
    run: settle,
    runtime,
    runtimeEnabled: true,
    scan: null,
    setHistory: vi.fn(),
    setMarket: vi.fn(),
    setMarketType: vi.fn(),
    setMaximum: vi.fn(),
    setScan: vi.fn(),
    state: pythonState(runtime),
    ...overrides,
  };
}

/**
 * Builds the live alerts panel props over a fresh DEMO runtime.
 * @param overrides Props replacing the defaults.
 * @return Panel props; `runtime` and `state` stay reachable for spies and
 *     assertions.
 */
function alertProps(
  overrides: Partial<ScriptAlertsPanelProps> = {}
): ScriptAlertsPanelProps {
  const runtime = createRuntime(() => [], DEMO);
  return {
    alerts: [],
    busy: false,
    chart: activeChart(runtime.workspace.get()),
    defaults: '{}',
    ensureSaved: savedVersion,
    load: vi.fn().mockResolvedValue(undefined),
    setMessage: vi.fn(),
    run: settle,
    runtimeEnabled: true,
    setTargets: vi.fn(),
    state: pythonState(runtime),
    subscriptions: [],
    targets: [],
    ...overrides,
  };
}

beforeEach(() => void localStorage.clear());

describe('script market filter panel', () => {
  it('edits the scan bounds through the setters', () => {
    const setHistory = vi.fn();
    const setMarket = vi.fn();
    const setMarketType = vi.fn();
    const setMaximum = vi.fn();
    const props = marketProps({
      setHistory,
      setMarket,
      setMarketType,
      setMaximum,
    });
    render(<ScriptMarketFilterPanel {...props} />);
    fireEvent.change(screen.getByLabelText('Market'), {
      target: {value: 'nyse'},
    });
    expect(setMarket).toHaveBeenCalledWith('nyse');
    fireEvent.change(screen.getByLabelText('Category'), {
      target: {value: 'etf'},
    });
    expect(setMarketType).toHaveBeenCalledWith('etf');
    fireEvent.change(screen.getByLabelText('Maximum symbols'), {
      target: {value: '250'},
    });
    expect(setMaximum).toHaveBeenCalledWith(250);
    fireEvent.change(screen.getByLabelText('History bars (0 = snapshots)'), {
      target: {value: '120'},
    });
    expect(setHistory).toHaveBeenCalledWith(120);
  });

  it('scans the saved version with the picked bounds', async () => {
    const setScan = vi.fn();
    const props = marketProps({setScan});
    const job = scanJob({status: 'pending'});
    const scan = vi.spyOn(props.state.client, 'scan').mockResolvedValue(job);
    render(<ScriptMarketFilterPanel {...props} />);
    fireEvent.click(screen.getByRole('button', {name: 'Scan market'}));
    await waitFor(() => void expect(setScan).toHaveBeenCalledWith(job));
    expect(scan).toHaveBeenCalledWith('my-script', {
      version: 1,
      venue: 'nasdaq',
      market_type: 'stock',
      max_symbols: 100,
      history_bars: 0,
      tf: props.chart.timeframe,
      inputs: {minimum_price: 10},
    });
  });

  it('refuses to scan an unsaved tab', async () => {
    const {failures, run} = recordingRun();
    const props = marketProps({
      ensureSaved: () => {
        throw new Error('Save this source first.');
      },
      run,
    });
    const scan = vi.spyOn(props.state.client, 'scan');
    render(<ScriptMarketFilterPanel {...props} />);
    fireEvent.click(screen.getByRole('button', {name: 'Scan market'}));
    await waitFor(
      () => void expect(failures).toEqual(['Save this source first.'])
    );
    expect(scan).not.toHaveBeenCalled();
    expect(props.setScan).not.toHaveBeenCalled();
  });

  it('disables the scan button while busy, without the runtime or mid-scan', () => {
    const view = render(
      <ScriptMarketFilterPanel {...marketProps({busy: true})} />
    );
    expect(screen.getByRole('button', {name: 'Scan market'})).toBeDisabled();
    view.rerender(
      <ScriptMarketFilterPanel {...marketProps({runtimeEnabled: false})} />
    );
    expect(screen.getByRole('button', {name: 'Scan market'})).toBeDisabled();
    view.rerender(
      <ScriptMarketFilterPanel
        {...marketProps({scan: scanJob({status: 'running'})})}
      />
    );
    expect(screen.getByRole('button', {name: 'Scan market'})).toBeDisabled();
    expect(screen.getByRole('button', {name: 'Cancel scan'})).toBeEnabled();
  });

  it('cancels a running scan', async () => {
    const setScan = vi.fn();
    const props = marketProps({
      scan: scanJob({job_id: 'scan-9', status: 'running'}),
      setScan,
    });
    const cancelled = scanJob({job_id: 'scan-9', status: 'cancelled'});
    const cancel = vi
      .spyOn(props.state.client, 'cancelScan')
      .mockResolvedValue(cancelled);
    render(<ScriptMarketFilterPanel {...props} />);
    fireEvent.click(screen.getByRole('button', {name: 'Cancel scan'}));
    await waitFor(() => void expect(setScan).toHaveBeenCalledWith(cancelled));
    expect(cancel).toHaveBeenCalledWith('scan-9');
  });

  it('reports scan progress, matches and per-symbol errors', () => {
    const props = marketProps({
      scan: scanJob({
        error: 'partial failure',
        errors: [{instrument_id: 'mock:stock:BAD', error: 'boom'}],
        matches: [{instrument_id: 'mock:stock:AAPL'}],
        scanned: 3,
        status: 'complete',
        total: 5,
        universe_count: 4,
      }),
    });
    const view = render(<ScriptMarketFilterPanel {...props} />);
    const status = screen.getByRole('status');
    expect(status).toHaveTextContent('3/5 evaluated');
    expect(status).toHaveTextContent('4 eligible');
    expect(status).toHaveTextContent('1 matches');
    expect(status).toHaveTextContent('1 errors partial failure');
    expect(screen.getByRole('button', {name: 'mock:stock:AAPL'})).toBeVisible();
    expect(screen.getByText('Per-symbol errors')).toBeInTheDocument();
    expect(screen.getByText(/"error": "boom"/)).toBeInTheDocument();
    view.rerender(
      <ScriptMarketFilterPanel
        {...marketProps({
          scan: scanJob({error: 'script crashed', status: 'failed'}),
        })}
      />
    );
    expect(screen.getByRole('status')).toHaveTextContent('0 matches');
    expect(screen.getByRole('status')).toHaveTextContent(
      '0 errors script crashed'
    );
  });

  it('picks string matches on the chart and ignores other ids', () => {
    const props = marketProps({
      scan: scanJob({
        matches: [{instrument_id: 'mock:stock:AAPL'}, {instrument_id: 42}],
      }),
    });
    render(<ScriptMarketFilterPanel {...props} />);
    const before = activeChart(props.runtime.workspace.get()).instrument_id;
    fireEvent.click(screen.getByRole('button', {name: '42'}));
    expect(activeChart(props.runtime.workspace.get()).instrument_id).toBe(
      before
    );
    fireEvent.click(screen.getByRole('button', {name: 'mock:stock:AAPL'}));
    expect(activeChart(props.runtime.workspace.get()).instrument_id).toBe(
      'mock:stock:AAPL'
    );
  });
});

describe('script alerts panel', () => {
  it('lists owned alert jobs and hides built-in ones', () => {
    const props = alertProps({
      alerts: [
        alertJob({
          emitted: 3,
          enabled: true,
          job_id: 'owned',
          last_error: 'boom',
          script_id: 'my-alert',
          version: 2,
        }),
        alertJob({job_id: 'builtin', script_id: 'builtin:momentum'}),
        alertJob({job_id: 'unowned'}),
      ],
    });
    render(<ScriptAlertsPanel {...props} />);
    expect(screen.getByText('Live alerts on this script')).toBeVisible();
    const row = screen.getByText(/my-alert v2/);
    expect(row).toHaveTextContent('mock:perp:BTCUSD 5m');
    expect(row).toHaveTextContent('Enabled');
    expect(row).toHaveTextContent('3 alerts boom');
    expect(screen.queryByText(/builtin:momentum/)).toBeNull();
    expect(screen.getAllByRole('button', {name: 'Delete alert'})).toHaveLength(
      1
    );
  });

  it('selects external destinations for the new alert', () => {
    const props = alertProps({
      subscriptions: [
        subscription({subscription_id: 'sub-tg', channel: 'TELEGRAM'}),
        subscription({
          subscription_id: 'sub-mail',
          channel: 'EMAIL',
          target: 'trader@example.com',
        }),
      ],
      targets: ['sub-tg'],
    });
    /**
     * Owns the selected destinations so the lazy `checked` read resolves.
     * @return The alerts panel wired to real targets state.
     */
    function Harness(): ReactElement {
      const [targets, setTargets] = useState<string[]>(props.targets);
      return (
        <ScriptAlertsPanel
          {...props}
          targets={targets}
          setTargets={setTargets}
        />
      );
    }
    render(<Harness />);
    const telegram = screen.getByRole('checkbox', {name: /sub-tg/});
    expect(telegram).toBeChecked();
    fireEvent.click(telegram);
    expect(telegram).not.toBeChecked();
    const email = screen.getByRole('checkbox', {name: /sub-mail/});
    expect(email).not.toBeChecked();
    fireEvent.click(email);
    expect(email).toBeChecked();
    expect(telegram).not.toBeChecked();
  });

  it('enables a new live alert pinned to the saved version', async () => {
    const load = vi.fn().mockResolvedValue(undefined);
    const setMessage = vi.fn();
    const props = alertProps({
      defaults: '{"threshold": 200}',
      load,
      setMessage,
      subscriptions: [subscription({subscription_id: 'sub-tg'})],
      targets: ['sub-tg'],
    });
    const save = vi
      .spyOn(props.state.client, 'saveAlert')
      .mockResolvedValue(alertJob());
    render(<ScriptAlertsPanel {...props} />);
    fireEvent.click(
      screen.getByRole('button', {name: 'Enable new live alert'})
    );
    await waitFor(
      () =>
        void expect(setMessage).toHaveBeenCalledWith(
          'Future-bar Python alert enabled.'
        )
    );
    expect(save).toHaveBeenCalledWith({
      script_id: 'my-script',
      version: 1,
      instrument_id: props.chart.instrument_id,
      tf: props.chart.timeframe,
      inputs: {threshold: 200},
      subscription_ids: ['sub-tg'],
      enabled: true,
    });
    expect(load).toHaveBeenCalled();
  });

  it('toggles alert jobs between enabled and disabled', async () => {
    const load = vi.fn().mockResolvedValue(undefined);
    const owned = alertJob({
      enabled: true,
      job_id: 'job-on',
      script_id: 'my-alert',
      version: 2,
    });
    const off = alertJob({
      enabled: false,
      job_id: 'job-off',
      script_id: 'my-alert',
      version: 1,
    });
    const props = alertProps({alerts: [owned, off], load});
    const save = vi
      .spyOn(props.state.client, 'saveAlert')
      .mockResolvedValue(owned);
    render(<ScriptAlertsPanel {...props} />);
    fireEvent.click(screen.getByRole('button', {name: 'Disable'}));
    await waitFor(() => void expect(save).toHaveBeenCalledTimes(1));
    expect(save).toHaveBeenCalledWith(
      {
        script_id: 'my-alert',
        version: 2,
        instrument_id: owned.instrument_id,
        tf: owned.tf,
        enabled: false,
      },
      'job-on'
    );
    fireEvent.click(screen.getByRole('button', {name: 'Enable'}));
    await waitFor(() => void expect(save).toHaveBeenCalledTimes(2));
    expect(save).toHaveBeenLastCalledWith(
      {
        script_id: 'my-alert',
        version: 1,
        instrument_id: off.instrument_id,
        tf: off.tf,
        enabled: true,
      },
      'job-off'
    );
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('deletes an alert job', async () => {
    const load = vi.fn().mockResolvedValue(undefined);
    const props = alertProps({
      alerts: [alertJob({job_id: 'job-1', script_id: 'my-alert'})],
      load,
    });
    const remove = vi
      .spyOn(props.state.client, 'deleteAlert')
      .mockResolvedValue(undefined);
    render(<ScriptAlertsPanel {...props} />);
    fireEvent.click(screen.getByRole('button', {name: 'Delete alert'}));
    await waitFor(() => void expect(remove).toHaveBeenCalledWith('job-1'));
    expect(load).toHaveBeenCalled();
  });

  it('disables the alert controls while busy or without the runtime', () => {
    const view = render(
      <ScriptAlertsPanel
        {...alertProps({
          alerts: [alertJob({enabled: true, script_id: 'my-alert'})],
          busy: true,
        })}
      />
    );
    expect(
      screen.getByRole('button', {name: 'Enable new live alert'})
    ).toBeDisabled();
    expect(screen.getByRole('button', {name: 'Disable'})).toBeDisabled();
    expect(screen.getByRole('button', {name: 'Delete alert'})).toBeDisabled();
    view.rerender(
      <ScriptAlertsPanel {...alertProps({runtimeEnabled: false})} />
    );
    expect(
      screen.getByRole('button', {name: 'Enable new live alert'})
    ).toBeDisabled();
  });
});
