/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Terminal runtime: the composition root's object graph.
 *
 * Creates registries, stores and clients once per browser session and wires
 * them into the feature registry. Shell features receive this runtime;
 * third-party features only ever see their scoped `FeatureContext`.
 */

import {
  SessionCalendarCache,
  type BackendClients,
  type CalendarId,
  type InstrumentId,
  type OrderMode,
  type WorkspaceDocument,
} from '@joseph/contracts';
import {
  LOCALE_STORAGE_KEY,
  parseLocalePreference,
  resolveSystemLocale,
  setActiveLocale,
  type LocaleId,
  type LocalePreference,
} from '@joseph/i18n';
import {applyDocumentLocale, initAppI18n, systemLanguageTags} from './i18n';
import type {ChartFeedState} from '../shell/feed-status';
import {
  LARGE_NUMBERS_STORAGE_KEY,
  parseLargeNumberStyles,
  type LargeNumberStyles,
} from '../shell/chart-appearance';
import type {ChartPort} from '@joseph/chart-core';
import {
  SharedDrawingStores,
  ToolRegistry,
  type DrawingController,
  type DrawingSeriesSync,
  type DrawingStore,
} from '@joseph/drawing-core';
import {
  BrowserStorage,
  FeatureRegistry,
  type ActiveWatchlist,
  MemoryStorage,
  createChartLayerRegistry,
  createCommandRegistry,
  createEventBus,
  createHotkeyRegistry,
  createSettingsStore,
  createSlotRegistry,
  createStore,
  type CapabilitySet,
  type ChartLayerHost,
  type CommandRegistry,
  type Disposer,
  type EventBus,
  type HotkeyHost,
  type KeyValueStorage,
  type Notifier,
  type ReadableStore,
  type SlotRegistry,
  type TerminalSelection,
  type WritableStore,
} from '@joseph/feature-registry';
import {
  ChartDefaultsRepository,
  EMPTY_DETACH_STATE,
  TemplateRepository,
  DrawingTemplateRepository,
  WorkspaceRepository,
  WorkspaceSetRepository,
  activeChart,
  activeWorkspace,
  createAutosaver,
  createDefaultWorkspace,
  createWorkspaceSet,
  keymapCommandBindings,
  resolveKeymap,
  sanitizeKeymapOverrides,
  workspaceReducer,
  workspaceSetReducer,
  type DetachState,
  type DetachedPaneRef,
  type KeymapEnvironment,
  type KeymapOverrides,
  type PaletteState,
  type ReplayState,
  type WorkspaceAction,
  type WorkspaceSetAction,
  type WorkspaceSetState,
} from '@joseph/terminal-shell';
import type {WebFeature, WebView} from '../shell/react-bindings';
import {buildClients} from './clients';
import {detectDesktopBridge, type DesktopBridge} from './desktop-bridge';
import {readConfig, type TerminalConfig} from './env';
import {createSessionTokens, type SessionTokens} from './session-tokens';
import {createWorkspaceSync, type WorkspaceSync} from './workspace-sync';

/** Contract major version shipped by this build. */
export const CONTRACT_VERSION = 1;

/** Settings id of the keyboard shortcut overrides. */
export const KEYMAP_SETTINGS_ID = 'shell.keyboard';

/** Settings version of the keyboard shortcut overrides. */
export const KEYMAP_SETTINGS_VERSION = 1;

/**
 * Namespace of the drawings repository. Drawings belong to the instrument,
 * not to a workspace: every workspace charting it shows them. It is the id
 * of the single workspace saved before workspace sets, so drawings made
 * then stay in place.
 */
export const DRAWING_NAMESPACE = 'default';

/** Toast message. */
export interface Toast {
  /** Id, increasing per runtime; used to dismiss the toast. */
  id: number;
  /** Text shown to the user. */
  message: string;
  /** Tone; sets the accent color. */
  tone: 'info' | 'success' | 'warning' | 'error';
}

/** Point shared between charts for crosshair sync. */
export interface SyncedPoint {
  /** Chart the pointer is over; it ignores its own broadcast. */
  sourceChartId: string;
  /** Instrument of that chart; only charts of it show the price line. */
  instrumentId: string;
  /** Time (UTC ms) and price, or null when the pointer left the chart. */
  point: {timeMs: number; price: number} | null;
}

/** In-memory publish/subscribe channel without a current value. */
export interface Broadcast<T> {
  /**
   * Delivers a value synchronously to every current subscriber.
   * @param value Value to deliver.
   */
  emit(value: T): void;
  /**
   * Subscribes a handler to later values.
   * @param handler Called with each emitted value.
   * @return Function that unsubscribes the handler.
   */
  subscribe(handler: (value: T) => void): Disposer;
}

/**
 * Creates a broadcast channel.
 * @return Channel with no subscribers.
 */
export function createBroadcast<T>(): Broadcast<T> {
  const handlers = new Set<(value: T) => void>();
  return {
    emit(value) {
      // Iterate a copy: a handler may unsubscribe (or subscribe) while the
      // value is being delivered.
      for (const handler of [...handlers]) {
        handler(value);
      }
    },
    subscribe(handler) {
      handlers.add(handler);
      return () => {
        handlers.delete(handler);
      };
    },
  };
}

/** Drawing state shared by panes, the toolbar and drawing commands. */
export interface DrawingSession {
  /** Controllers per chart id. */
  controllers: Map<string, DrawingController>;
  /** Stores per chart id; charts of one instrument share one store. */
  stores: Map<string, DrawingStore>;
  /** One live store per instrument, leased by the charts that show it. */
  shared: SharedDrawingStores;
  /** Engine series of engine-backed drawings, per chart id. */
  series: Map<string, DrawingSeriesSync>;
  /** Armed tool id (null = pointer). */
  activeTool: WritableStore<string | null>;
  /** Whether magnet snapping to bar prices is on (saved per browser). */
  magnet: WritableStore<boolean>;
  /** Bumped whenever history availability may have changed. */
  revision: WritableStore<number>;
  /** Selected drawings (style editor and object list). */
  selection: WritableStore<DrawingSelection | null>;
  /**
   * Hide-all mode: no drawing is drawn or hit, and each keeps its own
   * visibility (saved per browser).
   */
  hideAll: WritableStore<boolean>;
  /**
   * Lock-all mode: no drawing can be moved or deleted, and each keeps its
   * own lock (saved per browser).
   */
  lockAll: WritableStore<boolean>;
  /** Whether a tool stays armed after a drawing (saved per browser). */
  stayInDrawing: WritableStore<boolean>;
  /** The user's drawing defaults and templates (saved per browser). */
  templates: DrawingTemplateRepository;
}

/** Selected drawings on one chart. */
export interface DrawingSelection {
  /** Chart id. */
  chartId: string;
  /** Primary (last selected) drawing id. */
  drawingId: string;
  /**
   * Every selected drawing id, the primary last; absent means the primary
   * alone.
   */
  ids?: readonly string[];
}

/** Request to open a chart study's settings dialog. */
export interface IndicatorSettingsRequest {
  /** Chart whose study is configured. */
  chartId: string;
  /** Study id, e.g. `builtin:volume_delta`. */
  studyId: string;
}

/** Tabs of the chart settings dialog. */
export type ChartSettingsTab =
  'symbol' | 'status' | 'scales' | 'canvas' | 'trading' | 'events';

/** Request to open the chart settings dialog. */
export interface ChartSettingsRequest {
  /** Chart whose settings are edited. */
  chartId: string;
  /** Tab shown first. */
  tab: ChartSettingsTab;
}

/** Window actions for detached panes (main window only). */
export interface WindowActions {
  /** Whether this browser can link windows (BroadcastChannel). */
  readonly supported: boolean;
  /**
   * Opens a pane in another window. Call from a click handler: browsers
   * block windows opened without a user gesture.
   * @param ref Pane to detach.
   * @param title Title shown in placeholders and messages.
   */
  detach(ref: DetachedPaneRef, title: string): void;
  /**
   * Closes the pane's window and shows the pane here again.
   * @param key Pane key (`paneKey` of its reference).
   */
  redock(key: string): void;
  /**
   * Brings the pane's window to the front.
   * @param key Pane key (`paneKey` of its reference).
   */
  focus(key: string): void;
  /**
   * Re-opens a remembered pane's window (from a click).
   * @param key Pane key (`paneKey` of its reference).
   */
  reopen(key: string): void;
  /** Re-opens every remembered pane without a window (from a click). */
  reopenAll(): void;
}

/** Window role and pop-out wiring. */
export interface RuntimeOptions {
  /** `main` owns and saves the workspace; `popout` mirrors it. */
  role?: 'main' | 'popout';
  /** Workspace id (default `default`). */
  workspaceId?: string;
  /**
   * Chart a pop-out shows; it stays the active chart, so commands, the
   * order ticket and trading guards (replay) refer to it.
   */
  pinnedChartId?: string | null;
  /**
   * Receives every workspace action applied locally (pop-outs forward
   * them to the main window).
   * @param action Applied action.
   */
  onAction?: (action: WorkspaceAction) => void;
  /**
   * Desktop shell bridge; detected from the page by default (null in a
   * browser).
   */
  desktop?: DesktopBridge | null;
}

/** Everything the shell owns. */
export interface TerminalRuntime {
  /** Window role. */
  role: 'main' | 'popout';
  /** Build-time configuration. */
  config: TerminalConfig;
  /** Backend clients. */
  clients: BackendClients;
  /**
   * Market and Execution session tokens (OS keychain on desktop, the
   * build-time development token in a browser).
   */
  sessionTokens: SessionTokens;
  /** Desktop shell bridge, or null in a browser. */
  desktop: DesktopBridge | null;
  /**
   * Exchange session calendars (engine `GET /v1/calendars/…/sessions`, or
   * generated in DEMO), shared by charts, replay, drawings and features.
   */
  calendars: SessionCalendarCache;
  /** Capabilities the clients provide; features require them by name. */
  capabilities: WritableStore<CapabilitySet>;
  /** Browser storage (safe when blocked). */
  storage: KeyValueStorage;
  /** Workspace document: the shown workspace of `workspaces`. */
  workspace: ReadableStore<WorkspaceDocument>;
  /**
   * Applies a workspace action (a pop-out also forwards it to the main
   * window).
   * @param action Action to apply.
   */
  dispatch(action: WorkspaceAction): void;
  /**
   * The workspace tabs above the top bar (in a pop-out, only its own
   * workspace). Only the shown one has charts on screen.
   */
  workspaces: ReadableStore<WorkspaceSetState>;
  /**
   * Changes the workspace tabs (main window only). Before another
   * workspace shows, pop-outs come back to this window, replays end, the
   * armed tool and the maximized chart are dropped.
   * @param action Set action.
   */
  dispatchWorkspaces(action: WorkspaceSetAction): void;
  /** Saves the workspace set in the browser and on the Market engine. */
  workspaceSync: WorkspaceSync;
  /** Namespace of the drawings repository (`DRAWING_NAMESPACE`). */
  drawingNamespace: string;
  /** Chart shown alone in the grid (Alt+Enter), or null for the layout. */
  maximized: WritableStore<string | null>;
  /** Text of the open interval prompt (type a number), or null. */
  intervalPrompt: WritableStore<string | null>;
  /** Whether the indicator library is open (`/`). */
  indicatorLibrary: WritableStore<boolean>;
  /** How keymap defaults resolve in this window (desktop or browser). */
  keymapEnv: KeymapEnvironment;
  /** Selected trading account id, or null before one is chosen. */
  account: WritableStore<string | null>;
  /** Selected order mode. LIVE is never the default. */
  orderMode: WritableStore<OrderMode>;
  /**
   * Selection read model derived from the active chart, account, order mode
   * and replay state; it changes only when one of its fields does.
   */
  selection: ReadableStore<TerminalSelection>;
  /** Command registry (palette, hotkeys, menus). */
  commands: CommandRegistry;
  /** Hotkey bindings to commands. */
  hotkeys: HotkeyHost;
  /** UI slots that features contribute views to. */
  slots: SlotRegistry<WebView>;
  /** Chart overlay layer providers. */
  chartLayers: ChartLayerHost;
  /** Event bus between features. */
  events: EventBus;
  /** Shows toasts (at most four at a time, each for 6 s). */
  notifier: Notifier;
  /** Feature registry. */
  registry: FeatureRegistry<WebView>;
  /** Registered drawing tools. */
  tools: ToolRegistry;
  /** Drawing state shared by panes and the toolbar. */
  drawing: DrawingSession;
  /** Toasts on screen, oldest first. */
  toasts: WritableStore<readonly Toast[]>;
  /** Color theme (saved per browser). */
  theme: WritableStore<'dark' | 'light'>;
  /**
   * Language preference (saved per browser): `system` follows the
   * browser's language tags, otherwise a fixed locale.
   */
  locale: WritableStore<LocalePreference>;
  /** Command palette state. */
  palette: WritableStore<PaletteState>;
  /** Crosshair sync channel. */
  crosshair: Broadcast<SyncedPoint>;
  /**
   * The open watchlist, as last published on `watchlist.active`; the
   * symbol search stars rows against it.
   */
  activeWatchlist: ReadableStore<ActiveWatchlist>;
  /** Provenance reported by each chart pane. */
  feedStates: WritableStore<Readonly<Record<string, ChartFeedState>>>;
  /** Session calendar each chart pane resolved for its instrument. */
  chartCalendars: WritableStore<Readonly<Record<string, CalendarId>>>;
  /**
   * Latest request to reveal a panel tab (`shell.showPanel`); slot hosts
   * select and expand the tab when its slot matches.
   */
  panelRequest: WritableStore<PanelRequest | null>;
  /** Bar replay state per chart id (absent = live). */
  replay: WritableStore<Readonly<Record<string, ReplayState>>>;
  /** Mounted chart ports per chart id (screenshots, data window). */
  charts: Map<string, ChartPort>;
  /** Whether the data window is shown on charts (saved per browser). */
  dataWindow: WritableStore<boolean>;
  /** Open indicator settings dialog, if any. */
  indicatorSettings: WritableStore<IndicatorSettingsRequest | null>;
  /** Saved chart templates. */
  templates: TemplateRepository;
  /** Open chart settings dialog, if any. */
  chartSettingsDialog: WritableStore<ChartSettingsRequest | null>;
  /** The user's settings for new charts (saved per browser). */
  chartDefaults: ChartDefaultsRepository;
  /** Large-number style per market group (saved per browser). */
  largeNumbers: WritableStore<LargeNumberStyles>;
  /**
   * Keyboard shortcut overrides by stable action id (saved per browser
   * profile under `joseph.settings.shell.keyboard`); the hotkey dispatcher
   * follows every change.
   */
  keymap: WritableStore<KeymapOverrides>;
  /** Whether the keyboard shortcut settings are open. */
  keyboardSettings: WritableStore<boolean>;
  /** Panes living in other windows (main window view). */
  detached: WritableStore<DetachState>;
  /** Pop-out window actions; null until linked (and in pop-outs). */
  windows: WritableStore<WindowActions | null>;
  /**
   * Replaces the workspace with one from another window without
   * forwarding it (pop-outs adopt the main window's document).
   * @param doc Workspace document.
   */
  adoptWorkspace(doc: WorkspaceDocument): void;
  /** Persists pending workspace changes immediately. */
  flush(): void;
}

/** Request to reveal one tab of a tabbed slot. */
export interface PanelRequest {
  /** Slot hosting the tab. */
  slot: 'side-panel' | 'bottom-panel';
  /** Contribution id of the tab. */
  id: string;
  /** Increments per request so repeated requests re-trigger. */
  nonce: number;
}

/**
 * Creates storage that works even when browser storage is blocked.
 * @return Local storage in the browser, memory storage during server
 *     rendering.
 */
function createStorage(): KeyValueStorage {
  if (typeof window === 'undefined') return new MemoryStorage();
  return new BrowserStorage(() => window.localStorage);
}

/**
 * Reads the saved theme.
 * @param storage Browser storage.
 * @return Saved theme; dark unless light was saved.
 */
function savedTheme(storage: KeyValueStorage): 'dark' | 'light' {
  return storage.getItem('joseph.theme') === 'light' ? 'light' : 'dark';
}

/**
 * Creates the runtime and registers features.
 * @param features Returns the features to register, given the runtime.
 * @param config Configuration; defaults to the build-time one (tests pass
 *     their own).
 * @param options Window role (main or pop-out) and pop-out wiring.
 * @return Runtime whose features are registered but not yet activated.
 */
export function createRuntime(
  features: (runtime: TerminalRuntime) => readonly WebFeature[],
  config: TerminalConfig = readConfig(),
  options: RuntimeOptions = {}
): TerminalRuntime {
  const role = options.role ?? 'main';
  const workspaceId = options.workspaceId ?? 'default';
  const pinned = options.pinnedChartId ?? null;
  /**
   * Keeps a pop-out's chart active.
   * @param doc Workspace.
   * @return Workspace with the pinned chart active.
   */
  const pin = (doc: WorkspaceDocument): WorkspaceDocument =>
    pinned !== null &&
    doc.active_chart_id !== pinned &&
    doc.charts.some(chart => chart.chart_id === pinned)
      ? {...doc, active_chart_id: pinned}
      : doc;
  const storage = createStorage();
  const toasts = createStore<readonly Toast[]>([]);
  let toastSeq = 0;
  const notifier: Notifier = {
    notify(message, tone = 'info') {
      toastSeq += 1;
      const id = toastSeq;
      // Keep at most four toasts; each disappears after 6 s.
      toasts.update(list => [...list.slice(-3), {id, message, tone}]);
      setTimeout(
        () => void toasts.update(list => list.filter(t => t.id !== id)),
        6000
      );
    },
  };
  const desktop =
    options.desktop === undefined ? detectDesktopBridge() : options.desktop;
  const sessionTokens = createSessionTokens(config, {
    desktop,
    onError: message => void notifier.notify(message, 'warning'),
  });
  const bundle = buildClients(config, sessionTokens);
  const market = bundle.clients.market;
  const calendars = new SessionCalendarCache(
    market.getSessions?.bind(market) ?? null
  );
  const repository = new WorkspaceRepository(storage);
  // Workspace writes are debounced by 400 ms. The shown workspace is also
  // saved on its own, where a pop-out reads it.
  const autosaver = createAutosaver(repository, 400);
  const setRepository = new WorkspaceSetRepository(
    storage,
    repository,
    workspaceId
  );
  const defaultInstrument: InstrumentId = config.demo
    ? 'mock:perp:BTCUSD'
    : 'binance:perp:BTCUSDT';
  const now = Date.now();
  // The main window shows the saved set (adopting the single workspace
  // saved before sets); a pop-out reads its own workspace.
  const stored = role === 'main' ? setRepository.load(now) : null;
  const initial =
    (stored ? activeWorkspace(stored.set) : null) ??
    repository.load(workspaceId, now) ??
    createDefaultWorkspace({
      workspaceId,
      instrumentId: defaultInstrument,
      timeframe: '5m',
      nowMs: now,
    });
  const workspace = createStore<WorkspaceDocument>(pin(initial));
  const workspaceSet = createStore<WorkspaceSetState>({
    set: stored?.set ?? createWorkspaceSet(initial, now),
    closed: [],
  });
  // The shown workspace's changes go into the set.
  workspace.subscribe(doc => {
    workspaceSet.update(state =>
      workspaceSetReducer(state, {type: 'update', workspace: doc}, Date.now())
    );
  });
  const account = createStore<string | null>(null);
  const orderMode = createStore<OrderMode>('PAPER');
  const replay = createStore<Readonly<Record<string, ReplayState>>>({});
  const deriveSelection = (): TerminalSelection => {
    const doc = workspace.get();
    const chart = activeChart(doc);
    return {
      chartId: chart.chart_id,
      instrumentId: chart.instrument_id,
      timeframe: chart.timeframe,
      feedMode: chart.feed_mode,
      accountId: account.get(),
      orderMode: orderMode.get(),
      replay: replay.get()[chart.chart_id] !== undefined,
    };
  };
  const selection = createStore<TerminalSelection>(deriveSelection());
  const refreshSelection = () => {
    const next = deriveSelection();
    const current = selection.get();
    // `Object.keys` widens to `string[]`; `next` was built with exactly the
    // `TerminalSelection` keys.
    const changed = (Object.keys(next) as Array<keyof TerminalSelection>).some(
      key => next[key] !== current[key]
    );
    if (changed) selection.set(next);
  };
  workspace.subscribe(refreshSelection);
  replay.subscribe(refreshSelection);
  account.subscribe(refreshSelection);
  orderMode.subscribe(refreshSelection);
  // Only the main window writes the workspace; pop-outs mirror it.
  if (role === 'main') workspace.subscribe(doc => void autosaver.schedule(doc));

  const chartDefaults = new ChartDefaultsRepository(storage);
  const dispatch = (action: WorkspaceAction) => {
    // New chart tabs start from the user's default settings.
    if (action.type === 'addChart' && !action.settings) {
      const settings = chartDefaults.load();
      if (settings) action = {...action, settings};
    }
    const before = workspace.get();
    const next = workspaceReducer(before, action, Date.now());
    workspace.set(pin(next));
    if (next !== before) options.onAction?.(action);
  };
  const maximized = createStore<string | null>(null);
  const intervalPrompt = createStore<string | null>(null);
  const indicatorLibrary = createStore(false);
  /**
   * Leaves the shown workspace: its pop-outs come back (their chart ids
   * mean nothing in another workspace), replays end, and the armed tool,
   * maximized chart and prompts go.
   */
  const leaveWorkspace = () => {
    const windows = runtime.windows.get();
    for (const pane of runtime.detached.get().panes) {
      windows?.redock(pane.key);
    }
    replay.set({});
    runtime.drawing.activeTool.set(null);
    for (const controller of runtime.drawing.controllers.values()) {
      controller.setTool(null);
    }
    maximized.set(null);
    intervalPrompt.set(null);
    indicatorLibrary.set(false);
    autosaver.flush();
  };
  const dispatchWorkspaces = (action: WorkspaceSetAction) => {
    if (role !== 'main') return;
    const nowMs = Date.now();
    const before = workspaceSet.get();
    let next = workspaceSetReducer(before, action, nowMs);
    if (next === before) return;
    if (
      activeWorkspace(next.set).workspace_id !== workspace.get().workspace_id
    ) {
      // Docking pop-outs changes the workspace being left: apply the
      // action to the set as it is afterwards.
      leaveWorkspace();
      next = workspaceSetReducer(workspaceSet.get(), action, nowMs);
    }
    const shown = activeWorkspace(next.set);
    workspaceSet.set(next);
    workspace.set(shown);
    // A pop-out opened right away reads the shown workspace from storage.
    autosaver.flush();
  };
  const workspaceSync = createWorkspaceSync({
    client: role === 'main' ? bundle.workspaces : null,
    repository: setRepository,
    initial: stored ?? {revision: 0, dirty: true},
    current: () => workspaceSet.get().set,
    adopt: set => void dispatchWorkspaces({type: 'replace', set}),
    onError: message => void notifier.notify(message, 'warning'),
  });
  if (role === 'main') {
    workspaceSet.subscribe(() => void workspaceSync.changed());
  }
  const commands = createCommandRegistry();
  const hotkeys = createHotkeyRegistry(commands);
  const keymapSettings = createSettingsStore(
    storage,
    KEYMAP_SETTINGS_ID,
    KEYMAP_SETTINGS_VERSION
  );
  const keymap = createStore<KeymapOverrides>(
    sanitizeKeymapOverrides(keymapSettings.read<unknown>({}))
  );
  const keymapEnv: KeymapEnvironment = {
    keepsBrowserReservedKeys:
      desktop?.info.keeps_browser_reserved_keys === true,
  };
  const applyKeymap = (overrides: KeymapOverrides) =>
    void hotkeys.setKeymap(
      keymapCommandBindings(resolveKeymap(overrides, undefined, keymapEnv))
    );
  applyKeymap(keymap.get());
  keymap.subscribe(overrides => {
    applyKeymap(overrides);
    keymapSettings.write(overrides);
  });
  const slots = createSlotRegistry<WebView>();
  const chartLayers = createChartLayerRegistry();
  const events = createEventBus();
  const activeWatchlist = createStore<ActiveWatchlist>({
    watchlistId: null,
    name: '',
    instrumentIds: [],
  });
  events.on('watchlist.active', list => void activeWatchlist.set(list));
  const capabilities = createStore<CapabilitySet>({
    names: new Set(bundle.capabilities),
  });
  const theme = createStore<'dark' | 'light'>(savedTheme(storage));
  theme.subscribe(value => void storage.setItem('joseph.theme', value));

  // Locale: resolve the preference before the i18n bootstrap reads the
  // active locale, then keep the store, the document and i18next in step.
  const locale = createStore<LocalePreference>(
    parseLocalePreference(storage.getItem(LOCALE_STORAGE_KEY))
  );
  const applyLocale = (preference: LocalePreference): void => {
    const resolved: LocaleId =
      preference === 'system'
        ? resolveSystemLocale(systemLanguageTags())
        : preference;
    setActiveLocale(resolved);
    applyDocumentLocale(resolved);
  };
  applyLocale(locale.get());
  initAppI18n();
  locale.subscribe(preference => {
    void storage.setItem(LOCALE_STORAGE_KEY, preference);
    applyLocale(preference);
  });

  const runtime: TerminalRuntime = {
    role,
    config,
    clients: bundle.clients,
    sessionTokens,
    desktop,
    calendars,
    capabilities,
    storage,
    workspace,
    dispatch,
    workspaces: workspaceSet,
    dispatchWorkspaces,
    workspaceSync,
    drawingNamespace: DRAWING_NAMESPACE,
    maximized,
    intervalPrompt,
    indicatorLibrary,
    keymapEnv,
    account,
    orderMode,
    selection,
    commands,
    hotkeys,
    slots,
    chartLayers,
    events,
    notifier,
    // Assigned right below, before `features(runtime)` can read it.
    registry: undefined as unknown as FeatureRegistry<WebView>,
    panelRequest: createStore<PanelRequest | null>(null),
    tools: new ToolRegistry(),
    drawing: {
      controllers: new Map(),
      stores: new Map(),
      shared: new SharedDrawingStores(),
      series: new Map(),
      activeTool: createStore<string | null>(null),
      magnet: createStore(storage.getItem('joseph.magnet') === 'on'),
      revision: createStore(0),
      selection: createStore<DrawingSelection | null>(null),
      hideAll: createStore(storage.getItem('joseph.drawing.hideAll') === 'on'),
      lockAll: createStore(storage.getItem('joseph.drawing.lockAll') === 'on'),
      stayInDrawing: createStore(
        storage.getItem('joseph.drawing.stayInDrawing') === 'on'
      ),
      templates: new DrawingTemplateRepository(storage),
    },
    toasts,
    theme,
    locale,
    palette: createStore<PaletteState>({open: false, query: '', index: 0}),
    crosshair: createBroadcast<SyncedPoint>(),
    activeWatchlist,
    feedStates: createStore<Readonly<Record<string, ChartFeedState>>>({}),
    chartCalendars: createStore<Readonly<Record<string, CalendarId>>>({}),
    replay,
    charts: new Map(),
    dataWindow: createStore(storage.getItem('joseph.dataWindow') === 'on'),
    indicatorSettings: createStore<IndicatorSettingsRequest | null>(null),
    templates: new TemplateRepository(storage),
    chartSettingsDialog: createStore<ChartSettingsRequest | null>(null),
    chartDefaults,
    largeNumbers: createStore<LargeNumberStyles>(
      parseLargeNumberStyles(storage.getItem(LARGE_NUMBERS_STORAGE_KEY))
    ),
    keymap,
    keyboardSettings: createStore(false),
    detached: createStore<DetachState>(EMPTY_DETACH_STATE),
    windows: createStore<WindowActions | null>(null),
    adoptWorkspace: doc => void workspace.set(pin(doc)),
    flush: () => {
      if (role !== 'main') return;
      autosaver.flush();
      void workspaceSync.flush();
    },
  };
  runtime.dataWindow.subscribe(
    on => void storage.setItem('joseph.dataWindow', on ? 'on' : 'off')
  );
  runtime.largeNumbers.subscribe(
    styles =>
      void storage.setItem(LARGE_NUMBERS_STORAGE_KEY, JSON.stringify(styles))
  );
  runtime.drawing.magnet.subscribe(
    on => void storage.setItem('joseph.magnet', on ? 'on' : 'off')
  );
  for (const [key, mode] of [
    ['joseph.drawing.hideAll', runtime.drawing.hideAll],
    ['joseph.drawing.lockAll', runtime.drawing.lockAll],
    ['joseph.drawing.stayInDrawing', runtime.drawing.stayInDrawing],
  ] as const) {
    mode.subscribe(on => {
      storage.setItem(key, on ? 'on' : 'off');
      // Every chart repaints with or without its drawings.
      for (const controller of runtime.drawing.controllers.values()) {
        controller.refresh();
      }
      runtime.drawing.revision.update(n => n + 1);
    });
  }
  runtime.registry = new FeatureRegistry<WebView>(
    {
      clients: bundle.clients,
      selection,
      select: patch => {
        const chartId = activeChart(workspace.get()).chart_id;
        if (patch.instrumentId) {
          dispatch({
            type: 'setInstrument',
            chartId,
            instrumentId: patch.instrumentId,
          });
        }
        if (patch.timeframe) {
          dispatch({type: 'setTimeframe', chartId, timeframe: patch.timeframe});
        }
        if (patch.accountId !== undefined) account.set(patch.accountId);
      },
      capabilities,
      commands,
      hotkeys,
      slots,
      chartLayers,
      events,
      notifier,
      storage,
      calendars,
    },
    {contractVersion: CONTRACT_VERSION}
  );
  runtime.registry.registerAll(features(runtime));
  if (typeof window !== 'undefined') {
    // Another window of this browser (a pop-out or a second tab) saved
    // drawings: merge them into the charts showing that instrument.
    window.addEventListener('storage', event => {
      if (event.storageArea === window.localStorage) {
        runtime.drawing.shared.sync(event.key);
      }
    });
    // The OS language changed while the preference follows the system.
    window.addEventListener('languagechange', () => {
      if (locale.get() === 'system') applyLocale('system');
    });
  }
  return runtime;
}
