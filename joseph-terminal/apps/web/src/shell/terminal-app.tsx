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
 * hotkey registry, then to the chart's contextual keys (arrows, `/`,
 * digits); keys they handle do not reach the browser's defaults.
 *
 * Workspaces: the row above the top bar lists them; only the shown one's
 * charts mount (the chart area is keyed by its id), and pop-outs link to
 * it.
 */

'use client';
import {
  activeChart,
  POPOUT_CHANNEL,
  broadcastChannelPort,
  decodeShareLink,
} from '@joseph/terminal-shell';
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import {translate} from '@joseph/i18n';
import {startMainDetach} from '../composition/detach';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {
  MARKET_OVERVIEW_TRIGGER,
  marketOverviewAvailable,
  marketOverviewOpen,
  setMarketOverview,
} from '../features/shell/market-overview';
import {installDesktopImporter} from '../features/shell/workspace-files';
import {ChartGrid} from './chart-grid';
import {ChartTabs} from './chart-tabs';
import {chartKeyCommand} from './chart-keys';
import {CommandPalette, StatusBar, Toasts} from './chrome';
import {DetachedBanner} from './detached';
import {DrawingToolbar} from './drawing-toolbar';
import {Heatmap} from './heatmap/heatmap-view';
import {IndicatorSettingsDialog} from './indicator-settings-dialog';
import {ChartSettingsDialog} from './chart-settings-dialog';
import {IntervalPrompt} from './interval-prompt';
import {KeyboardShortcutsDialog} from './keyboard-shortcuts';
import {ids} from './ids';
import {useStore} from './react-bindings';
import {RuntimeProvider} from './runtime-context';
import {SlotBoundary, SlotTabs} from './slot-host';
import {TopBar} from './top-bar';
import {WorkspaceTabs} from './workspace-tabs';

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
      translate('The shared workspace couldn’t be opened: {{error}}', 'shell', {
        error: result.error,
      }),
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
    translate('Opened the shared workspace. Your drawings were not changed.'),
    'success'
  );
}

/**
 * Renders the root terminal component.
 * @return Application shell.
 */
export function TerminalApp(): ReactElement {
  const [runtime] = useState(() => createRuntime(composeFeatures));
  const {t} = useTranslation('shell');
  const theme = useStore(runtime.theme);
  const workspace = useStore(runtime.workspace);
  const workspaceId = workspace.workspace_id;
  const statuses = useStore(runtime.registry.status);
  // A saved open overview stays hidden while its feature is turned off.
  const overview =
    marketOverviewAvailable(statuses) && marketOverviewOpen(workspace);
  const overviewRegion = useRef<HTMLElement>(null);
  const [ready, setReady] = useState(false);
  // Stable, so workspace updates do not rebuild the overview's layout.
  const dismissOverview = useCallback(() => {
    setMarketOverview(runtime, false);
    document.getElementById(MARKET_OVERVIEW_TRIGGER)?.focus();
  }, [runtime]);

  // Opening the overview moves focus into it; the charts behind are inert.
  useEffect(() => {
    if (overview) overviewRegion.current?.focus();
  }, [overview]);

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
    // In the desktop app, files it opens (tray, launch argument, handoff)
    // come to this importer, drawings included.
    const removeImporter = runtime.desktop
      ? installDesktopImporter(runtime, window)
      : null;
    const onKey = (event: KeyboardEvent) => {
      if (runtime.hotkeys.handle(event)) {
        event.preventDefault();
        return;
      }
      if (event.defaultPrevented) return;
      const chartKey = chartKeyCommand(event);
      if (
        chartKey &&
        runtime.commands.list().some(c => c.id === chartKey.command)
      ) {
        event.preventDefault();
        void runtime.commands
          .execute(chartKey.command, chartKey.args)
          .catch(() => undefined);
      }
    };
    // Save pending (debounced) workspace changes before the page goes away.
    const onUnload = () => void runtime.flush();
    window.addEventListener('keydown', onKey);
    window.addEventListener('beforeunload', onUnload);
    // The workspaces saved for this user on the Market engine.
    void runtime.workspaceSync.start();
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('beforeunload', onUnload);
      removeImporter?.();
      runtime.flush();
      runtime.workspaceSync.dispose();
    };
  }, [runtime]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  // Detachable panes: pop-out windows linked over BroadcastChannel. They
  // keep running across a reload of this window and reconnect by themselves.
  // Each workspace has its own channel; switching workspaces docks the
  // pop-outs first (`dispatchWorkspaces`) and relinks.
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
  }, [runtime, workspaceId]);

  return (
    <RuntimeProvider runtime={runtime}>
      <div
        className="terminal terminal--workspaces"
        data-demo={runtime.clients.demo}
        data-ready={ready}
      >
        <WorkspaceTabs />
        <TopBar />
        <div className="terminal__body" data-market-overview={overview}>
          <DrawingToolbar />
          <main
            key={workspaceId}
            className="terminal__charts"
            aria-label={t('Charts')}
            data-workspace={workspaceId}
            inert={overview}
          >
            <ChartTabs />
            <DetachedBanner />
            <ChartGrid />
          </main>
          {overview && (
            <section
              ref={overviewRegion}
              className="terminal__overview"
              aria-label={t('Market overview')}
              tabIndex={-1}
            >
              <SlotBoundary name={t('Market overview')}>
                <Heatmap
                  chart={activeChart(workspace)}
                  active
                  runtime={runtime}
                  onDismiss={dismissOverview}
                />
              </SlotBoundary>
            </section>
          )}
          <SlotTabs
            slot="side-panel"
            label={t('Side panel')}
            orientation="side"
          />
          <SlotTabs
            slot="bottom-panel"
            label={t('Bottom panel')}
            orientation="bottom"
          />
        </div>
        <StatusBar />
        <CommandPalette />
        <IndicatorSettingsDialog />
        <ChartSettingsDialog />
        <IntervalPrompt />
        <KeyboardShortcutsDialog />
        <Toasts />
      </div>
    </RuntimeProvider>
  );
}
