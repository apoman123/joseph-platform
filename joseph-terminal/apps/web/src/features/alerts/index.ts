/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alerts feature: strategy signals and the alert log (polled
 * every 15 s and merged with user-stream updates) with filters, local
 * acknowledgment and triage, explanation traces and chart focus; the alert
 * manager (create, edit and delete alert jobs on built-in or owned
 * scripts, studies on the chart, or price levels); alerts on the chart
 * (Alt+A at the pointer's price, the top-bar button, right-click "Add
 * alert", the "+" beside the price scale, alert lines with tags that drag
 * to move their alert, with undo); the fired-alert pop-ups and sounds; and
 * the notification settings and subscriptions.
 */

import type {OverlayLayer} from '@joseph/chart-core';
import type {Signal, Timeframe} from '@joseph/contracts';
import {createStore, type Disposer} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {createElement, useState} from 'react';
import type {
  WebFeature,
  WebSlotProps,
  WebView,
} from '../../shell/react-bindings';
import {derived, errorMessage} from '../trading/ui/hooks';
import {AlertChartMenu, type AlertMenuState} from './alert-chart-menu';
import {AlertsHost} from './alert-host';
import {ALERT_LAYER_ID, buildAlertLayer} from './alert-lines';
import {AlertManager} from './alert-manager';
import {AlertsPanel, type AlertsState} from './alerts-panel';
import {createAlertsRuntime, type AlertAppSettings} from './alerts-runtime';
import {AlertTopBarButton} from './alert-top-bar';
import {NotificationsPanel} from './notifications-panel';
import type {SignalTriage} from './ranking';
import {AlertSoundSettings} from './sound-settings';

/** Persisted alert settings (schema version 1; later fields optional). */
export interface AlertSettings {
  /** Acknowledged signal ids, newest first. */
  acked: string[];
  /** Dismissed signal ids (hidden from the list). */
  dismissed?: string[];
  /** Snoozed signal ids with their wake-up time (UTC ms). */
  snoozed?: Record<string, number>;
  /** Pop-ups, sound and alert lines. */
  app?: AlertAppSettings;
}

/**
 * Reads the triage part of stored settings defensively.
 * @param settings Stored settings.
 * @return Triage state; entries of the wrong type are dropped.
 */
export function triageFromSettings(settings: AlertSettings): SignalTriage {
  const snoozed: Record<string, number> = {};
  if (settings.snoozed && typeof settings.snoozed === 'object') {
    for (const [id, until] of Object.entries(settings.snoozed)) {
      if (typeof until === 'number' && Number.isFinite(until)) {
        snoozed[id] = until;
      }
    }
  }
  return {
    dismissed: Array.isArray(settings.dismissed)
      ? settings.dismissed.filter((id): id is string => typeof id === 'string')
      : [],
    snoozed,
  };
}

/**
 * Merges signals by id, newest bar first. Polls and the stream can deliver
 * the same signal in any order; a recorded signal never changes, so any
 * copy can replace another.
 * @param current Existing signals.
 * @param incoming New signals.
 * @return Merged list.
 */
export function mergeSignals(
  current: readonly Signal[],
  incoming: readonly Signal[]
): Signal[] {
  const byId = new Map(current.map(s => [s.signal_id, s]));
  for (const signal of incoming) {
    byId.set(signal.signal_id, signal);
  }
  return [...byId.values()].sort(
    (a, b) =>
      b.bar_close_ms - a.bar_close_ms || b.evaluated_at_ms - a.evaluated_at_ms
  );
}

/**
 * Returns whether a keyboard event is an undo (`mod+z`) or redo
 * (`mod+shift+z`, `mod+y`) chord.
 * @param event Keyboard event.
 * @return `undo`, `redo` or null.
 */
export function undoChord(event: KeyboardEvent): 'undo' | 'redo' | null {
  if (!(event.ctrlKey || event.metaKey) || event.altKey) return null;
  const key = event.key.toLowerCase();
  if (key === 'z') return event.shiftKey ? 'redo' : 'undo';
  if (key === 'y' && !event.shiftKey) return 'redo';
  return null;
}

/** The alerts feature. */
export const ALERTS_FEATURE: WebFeature = {
  manifest: {
    id: 'alerts',
    version: '1.0.0',
    owner: 'terminal-strategy',
    displayName: 'Alerts',
    description:
      'Strategy signals and alert-job events with reason trees, the alert manager, alerts on the chart with pop-ups and sounds, and notification destinations.',
    uiSlots: [
      'bottom-panel',
      'chart-overlay',
      'chart-context-menu',
      'toolbar',
      'status-bar',
    ],
    requiredCapabilities: ['strategy'],
    permissions: ['strategy:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'Signals and alert jobs stay on the server; only local acknowledgments, sound and alert-line settings in feature settings are kept for restoration.',
    },
  },
  activate(ctx) {
    const state = createStore<AlertsState>({
      signals: [],
      error: null,
      loaded: false,
    });
    const settings = ctx.settings.read<AlertSettings>({acked: []});
    const acked = createStore<readonly string[]>(
      Array.isArray(settings.acked) ? settings.acked : []
    );
    const triage = createStore<SignalTriage>(triageFromSettings(settings));
    const runtime = createAlertsRuntime(ctx, {
      stored: settings.app,
      // Pop-out windows (`/popout`) leave pop-ups and sounds to the main
      // window, so a fired alert rings once.
      announce:
        typeof window === 'undefined' ||
        !window.location.pathname.startsWith('/popout'),
    });
    const persist = () =>
      void ctx.settings.write<AlertSettings>({
        acked: [...acked.get()],
        dismissed: [...triage.get().dismissed],
        snoozed: {...triage.get().snoozed},
        app: runtime.settings.get(),
      });
    const disposers: Disposer[] = [
      () => void runtime.dispose(),
      acked.subscribe(persist),
      triage.subscribe(persist),
      runtime.settings.subscribe(persist),
    ];
    const load = async () => {
      try {
        const [{signals}, log] = await Promise.all([
          ctx.clients.strategy.listSignals({limit: 200}),
          ctx.clients.scripts.alertLog(200).catch(() => [] as Signal[]),
        ]);
        runtime.notice(log);
        state.update(s => ({
          signals: mergeSignals(mergeSignals(s.signals, signals), log),
          error: null,
          loaded: true,
        }));
      } catch (err) {
        state.update(s => ({...s, error: errorMessage(err), loaded: true}));
      }
    };
    void load();
    const timer = setInterval(() => void load(), 15_000);
    disposers.push(() => void clearInterval(timer));
    disposers.push(
      ctx.clients.userStream.subscribe([{channel: 'signals'}], envelope => {
        if (envelope.type === 'signal.created') {
          // Signal events carry a contract `Signal` as their payload.
          const signal = envelope.payload as Signal;
          runtime.notice([signal], {live: true});
          state.update(s => ({
            ...s,
            signals: mergeSignals(s.signals, [signal]),
          }));
        } else if (envelope.type === 'snapshot_required') {
          // The stream missed events: reload the list.
          void load();
        }
      })
    );

    // Alert lines, one layer per chart.
    disposers.push(
      ctx.chartLayers.register(chart =>
        derived<OverlayLayer | null>([runtime.jobs, runtime.settings], () =>
          buildAlertLayer(
            runtime.jobs.get() ?? [],
            chart.instrumentId,
            runtime.settings.get().lines,
            // A replayed chart (`atMs`) shows history: no moving there.
            chart.atMs == null
          )
        )
      )
    );

    // The pointer's price per chart, for Alt+A.
    const pointers = new Map<
      string,
      {instrumentId: string; timeframe: Timeframe; price: number | null}
    >();
    const menu = createStore<AlertMenuState | null>(null);
    // Ctrl+Z / Ctrl+Shift+Z undo and redo alert moves until the next press
    // anywhere else (drawings own the chord otherwise).
    let undoArmed = false;
    const onKey = (event: KeyboardEvent) => {
      const chord = undoChord(event);
      if (!chord || !undoArmed) return;
      const target = event.target as HTMLElement | null;
      if (target?.closest?.('input, textarea, select, [contenteditable]')) {
        return;
      }
      if (
        chord === 'undo'
          ? !runtime.history.canUndo()
          : !runtime.history.canRedo()
      ) {
        return;
      }
      event.preventDefault();
      event.stopImmediatePropagation();
      void (chord === 'undo' ? runtime.undo() : runtime.redo());
    };
    const onPress = () => {
      undoArmed = false;
    };
    window.addEventListener('keydown', onKey, {capture: true});
    window.addEventListener('pointerdown', onPress, {capture: true});
    disposers.push(() => {
      window.removeEventListener('keydown', onKey, {capture: true});
      window.removeEventListener('pointerdown', onPress, {capture: true});
    });

    disposers.push(
      ctx.events.on('chart.pointer', event => {
        pointers.set(event.chartId, event);
      }),
      ctx.events.on('chart.contextMenu', event => {
        const timeframe =
          pointers.get(event.chartId)?.timeframe ??
          ctx.selection.get().timeframe;
        const jobId =
          event.overlay?.layerId === ALERT_LAYER_ID
            ? event.overlay.modelId
            : null;
        menu.set({
          chartId: event.chartId,
          instrumentId: event.instrumentId,
          timeframe,
          price:
            Number.isFinite(event.price) && event.price !== 0
              ? event.price
              : null,
          jobId,
        });
      }),
      ctx.events.on('chart.overlayDragEnd', event => {
        if (event.layerId !== ALERT_LAYER_ID) return;
        void runtime.move(event.modelId, event.price).then(() => {
          undoArmed = true;
        });
      }),
      ctx.events.on('chart.overlayClick', event => {
        if (event.layerId !== ALERT_LAYER_ID) return;
        const job = runtime.jobs.get()?.find(j => j.job_id === event.modelId);
        if (job) runtime.dialog.set({mode: 'edit', job});
      }),
      ctx.events.on('study.addAlert', request => {
        runtime.dialog.set({
          mode: 'new',
          prefill: {
            instrumentId: request.instrumentId,
            timeframe: request.timeframe,
            study: request,
          },
        });
      })
    );
    // Undo and redo after an Undo button keep the chord armed.
    const undo = runtime.undo;
    const redo = runtime.redo;
    runtime.undo = async () => {
      const done = await undo();
      undoArmed = true;
      return done;
    };
    runtime.redo = async () => {
      const done = await redo();
      undoArmed = true;
      return done;
    };

    /**
     * Renders the merged alerts entry: a tab strip switching between the
     * live alerts panel and the alert manager.
     * @param props Slot props.
     * @return Element.
     */
    function AlertsSlot(props: WebSlotProps) {
      const [tab, setTab] = useState<'alerts' | 'manager'>('alerts');
      return createElement(
        'div',
        {'data-testid': 'alerts-tabs'},
        createElement(
          'div',
          {
            'className': 'j-tabs',
            'role': 'tablist',
            'aria-label': translate('Alerts tabs', 'features-other'),
          },
          createElement(
            'button',
            {
              'type': 'button',
              'role': 'tab',
              'className': 'j-tab',
              'aria-selected': tab === 'alerts',
              'onClick': () => void setTab('alerts'),
            },
            translate('Alerts', 'features-other')
          ),
          createElement(
            'button',
            {
              'type': 'button',
              'role': 'tab',
              'className': 'j-tab',
              'aria-selected': tab === 'manager',
              'onClick': () => void setTab('manager'),
            },
            translate('Alert manager', 'features-other')
          )
        ),
        tab === 'alerts'
          ? createElement(AlertsPanel, {
              ctx: props.ctx,
              state,
              acked,
              triage,
            })
          : createElement(AlertManager, {ctx: props.ctx, runtime})
      );
    }
    const view: WebView = AlertsSlot;
    /**
     * Renders the notification settings and subscriptions.
     * @param props Slot props.
     * @return Element.
     */
    function NotificationsSlot(props: WebSlotProps) {
      return createElement(NotificationsPanel, {
        ctx: props.ctx,
        settingsSection: createElement(AlertSoundSettings, {runtime}),
      });
    }
    /**
     * Renders the always-mounted host (mute, pop-ups, dialog).
     * @param props Slot props.
     * @return Element.
     */
    function HostSlot(props: WebSlotProps) {
      return createElement(AlertsHost, {ctx: props.ctx, runtime});
    }
    /**
     * Renders the chart menu items.
     * @param props Slot props.
     * @return Element.
     */
    function MenuSlot(props: WebSlotProps) {
      return createElement(AlertChartMenu, {ctx: props.ctx, runtime, menu});
    }
    /**
     * Renders the top-bar button.
     * @return Element.
     */
    function TopBarSlot() {
      return createElement(AlertTopBarButton, {
        run: () =>
          void ctx.commands.execute('alert.create').catch(() => undefined),
      });
    }
    disposers.push(
      ctx.commands.register({
        id: 'alert.create',
        title: 'Create alert',
        // Alt+A, the top bar and the "+": a price alert at the pointer's
        // price on the active chart (the "+" passes its own), else at the
        // last price.
        run: async args => {
          const given = (args ?? {}) as {
            chartId?: string;
            instrumentId?: string;
            timeframe?: Timeframe;
            price?: number;
          };
          const selection = ctx.selection.get();
          const chartId = given.chartId ?? selection.chartId;
          const pointer = pointers.get(chartId);
          const instrumentId =
            given.instrumentId ??
            pointer?.instrumentId ??
            selection.instrumentId;
          const timeframe =
            given.timeframe ?? pointer?.timeframe ?? selection.timeframe;
          const price =
            given.price ??
            (pointer?.instrumentId === instrumentId ? pointer.price : null);
          await runtime.createAt(instrumentId, timeframe, price ?? null);
        },
      }),
      ctx.slots.contribute('bottom-panel', {
        id: 'alerts',
        title: 'Alerts',
        order: 50,
        icon: 'bell',
        view,
      }),
      ctx.slots.contribute('bottom-panel', {
        id: 'alerts.notifications',
        title: 'Notifications',
        order: 55,
        icon: 'bell',
        view: NotificationsSlot,
      }),
      ctx.slots.contribute('status-bar', {
        id: 'alerts.host',
        title: 'Alert sounds',
        order: 5,
        view: HostSlot,
      }),
      ctx.slots.contribute('chart-context-menu', {
        id: 'alerts.context-menu',
        title: 'Alerts',
        order: 5,
        view: MenuSlot,
      }),
      ctx.slots.contribute('toolbar', {
        id: 'alerts.create',
        title: 'Create alert',
        order: 20,
        shortcut: 'Alt+A',
        view: TopBarSlot,
      })
    );
    return () => {
      for (const dispose of disposers.splice(0).reverse()) {
        dispose();
      }
    };
  },
};
