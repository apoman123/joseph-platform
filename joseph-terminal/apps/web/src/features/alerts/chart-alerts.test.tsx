/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for alerts on the chart: creating at a price (Alt+A,
 * the "+", the context menu), moving a line with undo and redo, editing
 * from a line, alerts from a study, and the fired-alert pop-ups and sound.
 */

import type {OverlayLayer} from '@joseph/chart-core';
import type {AlertJob, Signal} from '@joseph/contracts';
import type {ReadableStore} from '@joseph/feature-registry';
import {act, render, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type FakeContext,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {ALERT_LAYER_ID} from './alert-lines';
import {
  createAlertsRuntime,
  jobOfSignal,
  readAppSettings,
} from './alerts-runtime';
import {ALERTS_FEATURE, undoChord} from './index';
import type {AudioOut} from './sound';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered?.unmount();
  rendered = null;
});

/**
 * Renders the alerts host (status bar) of a fresh feature.
 * @return Rendered feature.
 */
async function host(): Promise<RenderedFeature> {
  rendered = await renderFeature(ALERTS_FEATURE, 'status-bar', 'alerts.host');
  return rendered;
}

/**
 * Returns the alert layer the feature shows on a chart.
 * @param ctx Fake context.
 * @return Layer store.
 * @throws `Error` when the feature registered no layer.
 */
function alertLayer(ctx: FakeContext): ReadableStore<OverlayLayer | null> {
  const provider = ctx.layerProviders[0];
  if (!provider) throw new Error('no alert layer');
  return provider({
    chartId: 'chart-1',
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: '5m',
  });
}

/**
 * Creates a price alert through Alt+A at a pointer price.
 * @param ctx Fake context.
 * @param price Pointer price.
 * @return The saved job.
 */
async function createAt(ctx: FakeContext, price: number): Promise<AlertJob> {
  const user = userEvent.setup();
  ctx.events.emit('chart.pointer', {
    chartId: 'chart-1',
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: '5m',
    price,
  });
  await act(() => ctx.commands.execute('alert.create'));
  const dialog = await screen.findByRole('dialog', {name: 'Create alert'});
  await user.click(within(dialog).getByTestId('alert-save'));
  await waitFor(() => void expect(dialog).not.toBeInTheDocument());
  const [job] = await ctx.clients.scripts.alerts();
  if (!job) throw new Error('no job saved');
  return job;
}

describe('alerts on the chart', () => {
  it('creates a price alert at the pointer with Alt+A and draws its line', async () => {
    const {ctx} = await host();
    const layer = alertLayer(ctx);
    const user = userEvent.setup();
    ctx.events.emit('chart.pointer', {
      chartId: 'chart-1',
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: '5m',
      price: 95123.456,
    });
    await act(() => ctx.commands.execute('alert.create'));
    const dialog = await screen.findByRole('dialog', {name: 'Create alert'});
    expect(within(dialog).getByTestId('alert-type')).toHaveValue('price');
    expect(within(dialog).getByTestId('alert-price-value')).toHaveValue(
      '95123.5'
    );
    expect(within(dialog).getByTestId('alert-price-operator')).toHaveValue(
      'crossing'
    );
    await user.selectOptions(
      within(dialog).getByTestId('alert-sound-tone'),
      'alarm'
    );
    await user.click(within(dialog).getByTestId('alert-save'));
    await waitFor(() => void expect(dialog).not.toBeInTheDocument());
    const [job] = await ctx.clients.scripts.alerts();
    expect(job?.price?.value).toBe('95123.5');
    expect(job?.sound).toEqual({tone: 'alarm'});
    await waitFor(
      () =>
        void expect(layer.get()?.models.map(m => m.id)).toEqual([job?.job_id])
    );
    expect(layer.get()?.layerId).toBe(ALERT_LAYER_ID);
  });

  it('uses the last price without a pointer, and the "+" price when given', async () => {
    const {ctx} = await host();
    await act(() => ctx.commands.execute('alert.create'));
    const dialog = await screen.findByRole('dialog', {name: 'Create alert'});
    expect(within(dialog).getByTestId('alert-price-value')).toHaveValue(
      '95000'
    );
    await userEvent.setup().click(within(dialog).getByText('Cancel'));
    await act(() =>
      ctx.commands.execute('alert.create', {
        chartId: 'chart-2',
        instrumentId: 'mock:perp:ETHUSD',
        timeframe: '1h',
        price: 3400.04,
      })
    );
    const plus = await screen.findByRole('dialog', {name: 'Create alert'});
    expect(within(plus).getByTestId('alert-symbol')).toHaveValue(
      'mock:perp:ETHUSD'
    );
    expect(within(plus).getByTestId('alert-timeframe')).toHaveValue('1h');
  });

  it('moves an alert by dragging its line, with undo and redo', async () => {
    const {ctx} = await host();
    const job = await createAt(ctx, 95000);
    await act(async () => {
      ctx.events.emit('chart.overlayDragEnd', {
        chartId: 'chart-1',
        layerId: ALERT_LAYER_ID,
        modelId: job.job_id,
        price: 96000.04,
      });
    });
    await waitFor(async () => {
      const [saved] = await ctx.clients.scripts.alerts();
      expect(saved?.price?.value).toBe('96000');
    });
    expect(await screen.findByTestId('alert-move-notice')).toHaveTextContent(
      'Alert moved to 96000'
    );
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {key: 'z', ctrlKey: true})
      );
    });
    await waitFor(async () => {
      const [saved] = await ctx.clients.scripts.alerts();
      expect(saved?.price?.value).toBe('95000');
    });
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {key: 'z', ctrlKey: true, shiftKey: true})
      );
    });
    await waitFor(async () => {
      const [saved] = await ctx.clients.scripts.alerts();
      expect(saved?.price?.value).toBe('96000');
    });
    // A press elsewhere hands Ctrl+Z back to the drawings.
    await act(async () => {
      window.dispatchEvent(new PointerEvent('pointerdown'));
      window.dispatchEvent(
        new KeyboardEvent('keydown', {key: 'z', ctrlKey: true})
      );
    });
    const [after] = await ctx.clients.scripts.alerts();
    expect(after?.price?.value).toBe('96000');
    // The notice's Undo button works without the chord.
    await userEvent.setup().click(await screen.findByTestId('alert-move-undo'));
    await waitFor(async () => {
      const [saved] = await ctx.clients.scripts.alerts();
      expect(saved?.price?.value).toBe('95000');
    });
  });

  it('edits an alert from its line and offers its menu on right-click', async () => {
    const {ctx} = await host();
    const job = await createAt(ctx, 95000);
    await act(async () => {
      ctx.events.emit('chart.overlayClick', {
        chartId: 'chart-1',
        layerId: ALERT_LAYER_ID,
        modelId: job.job_id,
        onScale: true,
      });
    });
    const edit = await screen.findByRole('dialog', {name: 'Edit alert'});
    expect(within(edit).getByTestId('alert-price-value')).toHaveValue('95000');
    await userEvent.setup().click(within(edit).getByText('Cancel'));
    const menu = ctx
      .contributions('chart-context-menu')
      .find(c => c.id === 'alerts.context-menu');
    if (!menu) throw new Error('no menu');
    const Menu = menu.view;
    const view = render(<Menu ctx={ctx} />);
    act(() => {
      ctx.events.emit('chart.contextMenu', {
        chartId: 'chart-1',
        instrumentId: 'mock:perp:BTCUSD',
        price: 95000,
        timeMs: null,
        overlay: {layerId: ALERT_LAYER_ID, modelId: job.job_id},
      });
    });
    const items = await view.findByTestId('alert-context-menu');
    expect(within(items).getByText('Edit alert…')).toBeInTheDocument();
    expect(within(items).getByText('Pause alert')).toBeInTheDocument();
    expect(
      within(items).getByText('Add alert at 95,000.00…')
    ).toBeInTheDocument();
    await userEvent.setup().click(within(items).getByText('Delete alert'));
    await waitFor(
      async () => void expect(await ctx.clients.scripts.alerts()).toEqual([])
    );
    view.unmount();
  });

  it('creates an alert from a study plot with its inputs snapshot', async () => {
    const {ctx} = await host();
    const user = userEvent.setup();
    act(() => {
      ctx.events.emit('study.addAlert', {
        chartId: 'chart-1',
        instrumentId: 'mock:perp:BTCUSD',
        timeframe: '5m',
        name: 'RSI',
        scriptId: 'builtin:rsi',
        version: 0,
        inputs: {length: 10},
        plots: ['RSI', 'Signal'],
        alertconditions: [],
        pine: false,
      });
    });
    const dialog = await screen.findByRole('dialog', {name: 'Create alert'});
    expect(within(dialog).getByTestId('alert-type')).toHaveValue('study');
    expect(within(dialog).getByText(/length 10/)).toBeInTheDocument();
    const condition = within(dialog).getByTestId('alert-study-condition');
    expect(
      within(condition)
        .getAllByRole('option')
        .map(o => o.textContent)
    ).toEqual(['RSI', 'Signal', 'Any alert() function call']);
    await user.selectOptions(
      within(dialog).getByTestId('alert-study-operator'),
      'crossing_up'
    );
    await user.type(within(dialog).getByTestId('alert-study-value'), '70');
    await user.click(within(dialog).getByTestId('alert-save'));
    await waitFor(() => void expect(dialog).not.toBeInTheDocument());
    const [job] = await ctx.clients.scripts.alerts();
    expect(job).toMatchObject({
      condition: 'script',
      script_id: 'builtin:rsi',
      version: 0,
      inputs: {length: 10},
      study: {kind: 'plot', plot: 'RSI', operator: 'crossing_up', value: '70'},
    });
  });

  it('shows a pop-up for a fired alert and closes it', async () => {
    const {ctx} = await host();
    const job = await createAt(ctx, 95000);
    const fire = ctx.clients.scripts.fireDemoAlert;
    if (!fire) throw new Error('DEMO has no fake trigger');
    const alertsEntry = ctx
      .contributions('bottom-panel')
      .find(c => c.id === 'alerts');
    if (!alertsEntry) throw new Error('no alerts entry');
    const AlertsView = alertsEntry.view;
    const view = render(<AlertsView ctx={ctx} />);
    await userEvent
      .setup()
      .click(await screen.findByRole('tab', {name: 'Alert manager'}));
    await userEvent
      .setup()
      .click(await view.findByTestId(`alert-fire-${job.job_id}`));
    const popup = await screen.findByTestId('alert-popup');
    expect(popup).toHaveTextContent('BTCUSD');
    expect(popup).toHaveAccessibleName(/Alert: Price crossing 95000/);
    await userEvent
      .setup()
      .click(within(popup).getByTestId('alert-popup-close'));
    expect(screen.queryByTestId('alert-popup')).toBe(null);
    view.unmount();
  });

  it('mutes from the status bar', async () => {
    await host();
    const mute = screen.getByTestId('alert-sound-mute');
    expect(mute).toHaveAttribute('aria-pressed', 'false');
    await userEvent.setup().click(mute);
    expect(mute).toHaveAttribute('aria-pressed', 'true');
  });
});

/**
 * Builds a stored price alert job.
 * @param jobId Job id.
 * @param patch Field overrides.
 * @return Job.
 */
function stubJob(jobId: string, patch: Partial<AlertJob> = {}): AlertJob {
  const job: AlertJob = {
    job_id: jobId,
    condition: 'price',
    script_id: null,
    version: 0,
    price: {operator: 'crossing', value: '1', source: 'close'},
    instrument_id: 'mock:perp:BTCUSD',
    tf: '5m',
    inputs: {},
    subscription_ids: [],
    enabled: true,
    history_bars: 500,
    created_at_ms: 1,
    last_processed_ms: 1,
    ...patch,
  };
  return job;
}

describe('alerts runtime', () => {
  /**
   * Builds a fired alert signal.
   * @param id Signal id.
   * @param jobId Job id in its key.
   * @return Signal.
   */
  function signal(id: string, jobId: string): Signal {
    return {
      signal_id: id,
      dedupe_key: `price|tenant|${jobId}|close|1`,
      tenant_id: 'tenant',
      strategy_id: 'price-alert',
      strategy_version_id: 'price-alert:v1',
      source_hash: '',
      instrument_id: 'mock:perp:BTCUSD',
      direction: 'NONE',
      timeframe: '5m',
      kind: 'CUSTOM_ALERT',
      severity: 'INFO',
      mode: 'ALERT_ONLY',
      bar_start_ms: 1,
      bar_close_ms: 2,
      evaluated_at_ms: Date.now(),
      data_source: 'DEMO',
      entry_price: null,
      stop_price: null,
      target_price: null,
      rr: null,
      message: 'fired',
      condition: 'crossing',
    };
  }

  it("rings an alert's own tone for new fires only", async () => {
    const ctx = createFakeContext();
    const played: number[] = [];
    const out: AudioOut = {
      currentTime: 0,
      sampleRate: 8000,
      play: samples => {
        played.push(samples.length);
        return () => undefined;
      },
      resume: vi.fn(),
    };
    const runtime = createAlertsRuntime(ctx, {audio: () => out});
    runtime.jobs.set([stubJob('job-9', {sound: {tone: 'ping', repeat: 1}})]);
    // The first poll is history.
    runtime.notice([signal('old', 'job-9')]);
    expect(runtime.popups.get()).toEqual([]);
    runtime.notice([signal('new', 'job-9')]);
    expect(runtime.popups.get().map(p => p.key)).toEqual(['new']);
    expect(runtime.popups.get()[0]?.job?.job_id).toBe('job-9');
    expect(runtime.player.isRinging('new')).toBe(true);
    expect(played).toEqual([4400]);
    runtime.dismiss('new');
    expect(runtime.player.isRinging('new')).toBe(false);
    // Turned off in the settings: no card and no sound.
    runtime.settings.update(s => ({...s, popups: false, sound: false}));
    runtime.notice([signal('later', 'job-9')], {live: true});
    expect(runtime.popups.get()).toEqual([]);
    expect(runtime.player.isRinging('later')).toBe(false);
    runtime.dispose();
  });

  it('leaves pop-ups and sounds to the main window in a pop-out', () => {
    const played: number[] = [];
    const runtime = createAlertsRuntime(createFakeContext(), {
      announce: false,
      audio: () => ({
        currentTime: 0,
        sampleRate: 8000,
        play: samples => {
          played.push(samples.length);
          return () => undefined;
        },
        resume: () => undefined,
      }),
    });
    runtime.notice([signal('popout', 'job-1')], {live: true});
    expect(runtime.popups.get()).toEqual([]);
    expect(runtime.player.isRinging('popout')).toBe(false);
    expect(played).toEqual([]);
    runtime.dispose();
  });

  it('maps signals to jobs and reads settings defensively', () => {
    expect(
      jobOfSignal(signal('s', 'job-2'), [stubJob('job-1'), stubJob('job-2')])
        ?.job_id
    ).toBe('job-2');
    expect(jobOfSignal(signal('s', 'x'), [])).toBe(null);
    expect(
      readAppSettings({
        popups: false,
        defaults: {tone: 'harp', repeat: 3, volume: 4},
      })
    ).toMatchObject({
      popups: false,
      sound: true,
      defaults: {tone: 'harp', repeat: 3, volume: 1},
    });
  });

  it('reads undo and redo chords', () => {
    const key = (init: KeyboardEventInit) => new KeyboardEvent('keydown', init);
    expect(undoChord(key({key: 'z', ctrlKey: true}))).toBe('undo');
    expect(undoChord(key({key: 'Z', metaKey: true, shiftKey: true}))).toBe(
      'redo'
    );
    expect(undoChord(key({key: 'y', ctrlKey: true}))).toBe('redo');
    expect(undoChord(key({key: 'z'}))).toBe(null);
    expect(undoChord(key({key: 'z', ctrlKey: true, altKey: true}))).toBe(null);
  });
});
