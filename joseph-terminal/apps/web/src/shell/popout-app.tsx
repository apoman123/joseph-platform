/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pop-out window (`/popout?pane=…`): one chart pane or one
 * dock panel in its own browser window.
 *
 * The window runs its own runtime and provider connection in the same mode
 * as the main window (DEMO or live engine) and the same features, so the
 * same trading guards apply: orders are refused while its chart replays,
 * LIVE stays off unless the execution engine grants it, and the order mode
 * starts at Paper (it is never copied from another window). The workspace,
 * link groups, theme and crosshair follow the main window over
 * `BroadcastChannel`; closing the window docks the pane again. The window
 * keeps running while the main window reloads and reconnects to the new
 * main window by itself; changes made here meanwhile are sent to it then.
 *
 * The window handles hotkeys like the main window. Its link state is shown
 * as a dot with the full text in a tooltip and as visually hidden text.
 */

'use client';
import {
  POPOUT_CHANNEL,
  activeChart,
  broadcastChannelPort,
  paneKey,
  parseGeometry,
  parsePopoutQuery,
  type PopoutTarget,
  resolveChartSettings,
} from '@joseph/terminal-shell';
import {History, Moon, PanelTopClose, Sun} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import {translate} from '@joseph/i18n';
import {
  startPopoutLink,
  type MainLinkState,
  type PopoutLink,
} from '../composition/detach';
import {readConfig} from '../composition/env';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {ChartContextMenu, chartTitle} from './chart-grid';
import {ScaleContextMenu} from './price-scale-menu';
import {ChartPane, type PaneMenu} from './chart-pane';
import {CommandPalette, StatusBar, Toasts} from './chrome';
import {DrawingToolbar} from './drawing-toolbar';
import {ids} from './ids';
import {IndicatorSettingsDialog} from './indicator-settings-dialog';
import {ChartSettingsDialog} from './chart-settings-dialog';
import {KeyboardShortcutsDialog} from './keyboard-shortcuts';
import {InstrumentSelector} from './instrument-selector';
import {ProvenanceBadge} from './provenance';
import {useStore} from './react-bindings';
import {RuntimeProvider, useRuntime} from './runtime-context';
import {useShortcutLabels, withShortcut} from './shortcuts';
import {SlotPanelView, SlotTabs} from './slot-host';
import {TimeframeControl} from './timeframe-menu';

/** Titles of detachable panels by contribution id. */
const PANEL_TITLES: Readonly<Record<string, string>> = {
  'market-info': 'Market',
  'watchlist': 'Watchlist',
  'screener': 'Screener',
  'alerts': 'Alerts',
};

/** Link state wording (tooltip and screen-reader text). */
const LINK_TEXT: Readonly<Record<MainLinkState, string>> = {
  connecting: 'Connecting to the main window…',
  linked: 'Linked to the main window',
  reconnecting:
    'The main window is reloading; changes made here are sent to it when it is back',
  lost: 'Main window not connected; changes stay in this window',
};

/**
 * Returns the title of the pane a pop-out shows. Panel titles and the
 * chart fallback are English source text and translate with the active
 * locale; the chart title itself is data and stays verbatim.
 * @param runtime Pop-out runtime.
 * @param target Pop-out target.
 * @return Title such as `BTCUSD 5m` or `Alerts`.
 */
function paneTitle(runtime: TerminalRuntime, target: PopoutTarget): string {
  const {ref} = target;
  if (ref.kind === 'panel') {
    const known = PANEL_TITLES[ref.panelId];
    return known ? translate(known) : ref.panelId;
  }
  const chart = runtime.workspace
    .get()
    .charts.find(c => c.chart_id === ref.chartId);
  return chart ? chartTitle(chart) : translate('Chart');
}

/**
 * Renders the pop-out route: validates the link, then the window.
 * @return Window content, or a help page for an incomplete link.
 */
export function PopoutApp(): ReactElement {
  const {t} = useTranslation('shell');
  const [target] = useState(() => parsePopoutQuery(window.location.search));
  if (!target) {
    return (
      <main className="static-page">
        <h1>{t('This window link is incomplete')}</h1>
        <p>
          {t(
            'Open panes in another window from the terminal: use the window button in a chart header or panel.'
          )}
        </p>
        <a className="j-btn j-btn--primary" href="/">
          {t('Open the terminal')}
        </a>
      </main>
    );
  }
  return <PopoutWindow target={target} />;
}

/**
 * Renders the pop-out window bound to one pane.
 * @param props Target pane.
 * @return Window frame.
 */
function PopoutWindow({target}: {target: PopoutTarget}): ReactElement {
  const {t} = useTranslation('shell');
  const linkRef = useRef<PopoutLink | null>(null);
  const [runtime] = useState(() =>
    createRuntime(composeFeatures, readConfig(), {
      role: 'popout',
      workspaceId: target.workspaceId,
      pinnedChartId: target.ref.kind === 'chart' ? target.ref.chartId : null,
      onAction: action => linkRef.current?.forward(action),
    })
  );
  const [link, setLink] = useState<PopoutLink | null>(null);
  const [ready, setReady] = useState(false);
  const theme = useStore(runtime.theme);
  const workspace = useStore(runtime.workspace);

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
    const next = startPopoutLink(
      runtime,
      {
        port: broadcastChannelPort(POPOUT_CHANNEL),
        open: () => null,
        now: () => Date.now(),
        windowId: `popout-${ids.next()}`,
      },
      {
        ref: target.ref,
        title: () => paneTitle(runtime, target),
        hidden: () => document.visibilityState === 'hidden',
        close: () => void window.close(),
        focus: () => void window.focus(),
        geometry: () =>
          parseGeometry({
            left: window.screenX,
            top: window.screenY,
            width: window.outerWidth,
            height: window.outerHeight,
          }),
      }
    );
    linkRef.current = next;
    setLink(next);
    // `pagehide` (not `beforeunload`) also fires on mobile. A page that
    // enters the back/forward cache (`persisted`) may come back, so it
    // does not say goodbye.
    const onHide = (event: PageTransitionEvent) => {
      if (!event.persisted) next.goodbye();
    };
    const onKey = (event: KeyboardEvent) => {
      if (runtime.hotkeys.handle(event)) event.preventDefault();
    };
    window.addEventListener('pagehide', onHide);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pagehide', onHide);
      window.removeEventListener('keydown', onKey);
      linkRef.current = null;
      next.dispose();
      setLink(null);
    };
  }, [runtime, target]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const title = paneTitle(runtime, target);
  useEffect(() => {
    document.title = `${title} · Joseph Terminal`;
  }, [title]);

  const chartId = target.ref.kind === 'chart' ? target.ref.chartId : null;
  const chartExists =
    chartId === null || workspace.charts.some(c => c.chart_id === chartId);
  return (
    <RuntimeProvider runtime={runtime}>
      <div
        className="terminal popout"
        data-demo={runtime.clients.demo}
        data-ready={ready}
        data-pane={paneKey(target.ref)}
        data-testid="popout"
      >
        <PopoutBar target={target} link={link} title={title} />
        {target.ref.kind === 'chart' ? (
          <div className="popout__body popout__body--chart">
            <DrawingToolbar />
            <main className="popout__main" aria-label={t('Chart')}>
              {chartExists && chartId ? (
                <PopoutChart chartId={chartId} />
              ) : (
                <MissingPane onClose={() => void window.close()} />
              )}
            </main>
            <SlotTabs
              slot="side-panel"
              label={t('Side panel')}
              orientation="side"
              storagePrefix="joseph.popout.panel"
              defaultCollapsed
              detachable={false}
            />
          </div>
        ) : (
          <div className="popout__body">
            <main
              className="popout__main popout__main--panel"
              aria-label={title}
            >
              <SlotPanelView slot={target.ref.slot} id={target.ref.panelId} />
            </main>
          </div>
        )}
        <StatusBar />
        <CommandPalette />
        <IndicatorSettingsDialog />
        <ChartSettingsDialog />
        <KeyboardShortcutsDialog />
        <Toasts />
      </div>
    </RuntimeProvider>
  );
}

/**
 * Renders the notice shown when the chart of a pop-out link is no longer
 * in the workspace.
 * @param props Close callback.
 * @return Notice.
 */
function MissingPane({onClose}: {onClose: () => void}): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className="j-empty popout__missing">
      <strong>{t('This chart is no longer in the workspace')}</strong>
      <p>
        {t('It was removed or the workspace was replaced in the main window.')}
      </p>
      <button type="button" className="j-btn" onClick={onClose}>
        {t('Close window')}
      </button>
    </div>
  );
}

/**
 * Renders the pop-out's chart pane with its context menu; Escape or any
 * press outside closes the menu.
 * @param props Chart id.
 * @return Pane, or null while the chart is missing.
 */
function PopoutChart({chartId}: {chartId: string}): ReactElement | null {
  const runtime = useRuntime();
  const workspace = useStore(runtime.workspace);
  const chart = workspace.charts.find(c => c.chart_id === chartId);
  const [menu, setMenu] = useState<PaneMenu | null>(null);
  const onMenu = useCallback(
    (_id: string, next: PaneMenu | null) => void setMenu(next),
    []
  );
  useEffect(() => {
    if (!menu) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== 'Escape') return;
      setMenu(null);
    };
    window.addEventListener('keydown', close);
    window.addEventListener('pointerdown', close);
    return () => {
      window.removeEventListener('keydown', close);
      window.removeEventListener('pointerdown', close);
    };
  }, [menu]);
  if (!chart) return null;
  return (
    <div className="popout__chart">
      <ChartPane chart={chart} active runtime={runtime} onMenu={onMenu} />
      {menu &&
        (menu.kind === 'scale' ? (
          <ScaleContextMenu
            menu={menu}
            chart={chart}
            settings={resolveChartSettings(chart.settings)}
            runtime={runtime}
            onClose={() => void setMenu(null)}
          />
        ) : (
          <ChartContextMenu
            menu={menu}
            chart={chart}
            runtime={runtime}
            onClose={() => void setMenu(null)}
          />
        ))}
    </div>
  );
}

/**
 * Renders the compact window bar: link state, the pane's instrument and
 * timeframe (charts), provenance, order mode, theme and "Bring back".
 * @param props Target, link (null until started) and title.
 * @return Header element.
 */
function PopoutBar({
  target,
  link,
  title,
}: {
  target: PopoutTarget;
  link: PopoutLink | null;
  title: string;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const theme = useStore(runtime.theme);
  const orderMode = useStore(runtime.orderMode);
  const feedStates = useStore(runtime.feedStates);
  const replayStates = useStore(runtime.replay);
  const linkState = useStore(link?.main ?? IDLE_LINK);
  const pending = useStore(link?.pending ?? IDLE_PENDING);
  const stateText = t(LINK_TEXT[linkState]);
  const linkText =
    pending > 0 && linkState !== 'linked'
      ? pending === 1
        ? t('{{state}} ({{count}} change waiting)', {
            state: stateText,
            count: pending,
          })
        : t('{{state}} ({{count}} changes waiting)', {
            state: stateText,
            count: pending,
          })
      : stateText;
  const chart = target.ref.kind === 'chart' ? activeChart(workspace) : null;
  const run = (id: string) =>
    void runtime.commands.execute(id).catch(() => undefined);
  const shortcut = useShortcutLabels();
  return (
    <header className="topbar popout__bar">
      <div className="brand" aria-label="Joseph Terminal">
        <span className="brand__mark" aria-hidden="true">
          J
        </span>
      </div>
      <span
        className="popout__link"
        data-state={linkState}
        data-pending={pending}
        title={linkText}
        data-testid="popout-link"
      >
        <span className="popout__link-dot" aria-hidden="true" />
        <span className="sr-only">{linkText}</span>
      </span>
      {chart ? (
        <>
          <InstrumentSelector
            instrumentId={chart.instrument_id}
            onSelect={instrumentId =>
              void runtime.dispatch({
                type: 'setInstrument',
                chartId: chart.chart_id,
                instrumentId,
              })
            }
          />
          <TimeframeControl chart={chart} />
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon"
            aria-label={t('Bar replay')}
            aria-pressed={replayStates[chart.chart_id] !== undefined}
            title={withShortcut(
              t('Bar replay'),
              shortcut('chart.replay.toggle')
            )}
            onClick={() => void run('chart.replay.toggle')}
          >
            <History size={16} aria-hidden="true" />
          </button>
        </>
      ) : (
        <strong className="popout__title">{title}</strong>
      )}
      <div className="topbar__spacer" />
      {chart && (
        <ProvenanceBadge state={feedStates[chart.chart_id] ?? 'CONNECTING'} />
      )}
      <span
        className="j-badge"
        title={t(
          'Order mode of this window. It starts at Paper and is never copied from another window.'
        )}
        data-testid="order-mode"
      >
        {orderMode === 'PAPER'
          ? t('Paper trading')
          : orderMode === 'SHADOW'
            ? t('Shadow mode')
            : t('Live trading')}
      </span>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon"
        aria-label={
          theme === 'dark'
            ? t('Switch to daylight theme')
            : t('Switch to night theme')
        }
        onClick={() => void run('theme.toggle')}
      >
        {theme === 'dark' ? (
          <Sun size={16} aria-hidden="true" />
        ) : (
          <Moon size={16} aria-hidden="true" />
        )}
      </button>
      <button
        type="button"
        className="j-btn j-btn--sm"
        data-testid="popout-bring-back"
        title={t(
          'Close this window and show the pane in the main window again'
        )}
        onClick={() => {
          if (link) link.bringBack();
          else window.close();
        }}
      >
        <PanelTopClose size={14} aria-hidden="true" />
        {t('Bring back')}
      </button>
    </header>
  );
}

/** Link-state store used before the link starts. */
const IDLE_LINK = {
  get: (): MainLinkState => 'connecting',
  subscribe: () => () => undefined,
};

/** Pending-count store used before the link starts. */
const IDLE_PENDING = {
  get: (): number => 0,
  subscribe: () => () => undefined,
};
