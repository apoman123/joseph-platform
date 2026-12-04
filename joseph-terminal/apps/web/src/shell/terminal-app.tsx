/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Terminal application shell (client only): creates the
 * runtime, activates the features and lays out the top bar, drawing
 * toolbar, chart grid, docks and status bar.
 *
 * Keyboard: one window-level `keydown` listener hands every key to the
 * hotkey registry; keys it handles do not reach the browser's defaults.
 */

'use client';
import {
  activeChart,
  POPOUT_CHANNEL,
  broadcastChannelPort,
  decodeShareLink,
} from '@joseph/terminal-shell';
import {useEffect, useState, type ReactElement} from 'react';
import {startMainDetach} from '../composition/detach';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {
  marketOverviewOpen,
  setMarketOverview,
} from '../features/shell/market-overview';
import {ChartGrid} from './chart-grid';
import {ChartTabs} from './chart-tabs';
import {CommandPalette, StatusBar, Toasts} from './chrome';
import {DetachedBanner} from './detached';
import {DrawingToolbar} from './drawing-toolbar';
import {Heatmap} from './heatmap/heatmap-view';
import {IndicatorSettingsDialog} from './indicator-settings-dialog';
import {ids} from './ids';
import {useStore} from './react-bindings';
import {RuntimeProvider} from './runtime-context';
import {SlotTabs} from './slot-host';
import {TopBar} from './top-bar';

/**
 * Applies a shared workspace from `#ws=` in the URL, if present. The hash
 * is removed first, so a reload does not import it again. Drawings live
 * outside the workspace document and stay unchanged.
 * @param runtime Main runtime.
 */
function importShareLink(runtime: TerminalRuntime): void {
  const match = /^#ws=([A-Za-z0-9_-]+)$/.exec(window.location.hash);
  if (!match?.[1]) return;
  const result = decodeShareLink(match[1], Date.now());
  history.replaceState(null, '', window.location.pathname);
  if (!result.ok) {
    runtime.notifier.notify(
      `The shared workspace couldn’t be opened: ${result.error}`,
      'error'
    );
    return;
  }
  runtime.dispatch({
    type: 'replace',
    workspace: {
      ...result.workspace,
      workspace_id: runtime.workspace.get().workspace_id,
    },
  });
  runtime.notifier.notify(
    'Opened the shared workspace. Your drawings were not changed.',
    'success'
  );
}

/**
 * Renders the root terminal component.
 * @return Application shell.
 */
export function TerminalApp(): ReactElement {
  const [runtime] = useState(() => createRuntime(composeFeatures));
  const theme = useStore(runtime.theme);
  const workspace = useStore(runtime.workspace);
  const overview = marketOverviewOpen(workspace);
  const [ready, setReady] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void runtime.registry.activateAll().then(() => {
      if (!cancelled) setReady(true);
    });
    const offCaps = runtime.capabilities.subscribe(
      () => void runtime.registry.refresh()
    );
    return () => {
      cancelled = true;
      offCaps();
      runtime.registry.deactivateAll();
    };
  }, [runtime]);

  useEffect(() => {
    importShareLink(runtime);
    const onKey = (event: KeyboardEvent) => {
      if (!event.defaultPrevented && runtime.hotkeys.handle(event)) {
        event.preventDefault();
      }
    };
    // Save pending (debounced) workspace changes before the page goes away.
    const onUnload = () => void runtime.flush();
    window.addEventListener('keydown', onKey);
    window.addEventListener('beforeunload', onUnload);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('beforeunload', onUnload);
      runtime.flush();
    };
  }, [runtime]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  // Detachable panes: pop-out windows linked over BroadcastChannel. They
  // keep running across a reload of this window and reconnect by themselves.
  useEffect(() => {
    const controller = startMainDetach(runtime, {
      port: broadcastChannelPort(POPOUT_CHANNEL),
      open: (url, name, features) => window.open(url, name, features),
      now: () => Date.now(),
      windowId: `main-${ids.next()}`,
    });
    runtime.windows.set(controller.actions);
    // Tell pop-outs the main window is going (a reload usually), so they
    // keep their changes for the next main window.
    const onHide = () => void controller.goodbye();
    window.addEventListener('pagehide', onHide);
    return () => {
      window.removeEventListener('pagehide', onHide);
      runtime.windows.set(null);
      controller.dispose();
    };
  }, [runtime]);

  return (
    <RuntimeProvider runtime={runtime}>
      <div
        className="terminal"
        data-demo={runtime.clients.demo}
        data-ready={ready}
      >
        <TopBar />
        <div className="terminal__body" data-market-overview={overview}>
          <DrawingToolbar />
          <main
            className="terminal__charts"
            aria-label="Charts"
            inert={overview}
          >
            <ChartTabs />
            <DetachedBanner />
            <ChartGrid />
          </main>
          {overview && (
            <main className="terminal__overview" aria-label="Market overview">
              <Heatmap
                chart={activeChart(workspace)}
                active
                runtime={runtime}
                onDismiss={() => {
                  setMarketOverview(runtime, false);
                  document.getElementById('market-overview-trigger')?.focus();
                }}
              />
            </main>
          )}
          <SlotTabs slot="side-panel" label="Side panel" orientation="side" />
          <SlotTabs
            slot="bottom-panel"
            label="Bottom panel"
            orientation="bottom"
          />
        </div>
        <StatusBar />
        <CommandPalette />
        <IndicatorSettingsDialog />
        <Toasts />
      </div>
    </RuntimeProvider>
  );
}
