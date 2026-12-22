/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Feature extension API: the contract between the terminal
 * shell and the features it composes.
 *
 * Features are vetted modules composed at build time. Each declares a
 * manifest, activates against a `FeatureContext` and returns a disposer that
 * removes every subscription, command, hotkey, slot contribution and overlay
 * layer it registered. Feature flags control exposure only; they can never
 * grant trading permission or bypass server-side risk.
 */

import type {OverlayLayer} from '@joseph/chart-core';
import type {
  BackendClients,
  FeedMode,
  InstrumentId,
  OrderMode,
  SessionCalendarCache,
  Timeframe,
} from '@joseph/contracts';
import type {Disposer, ReadableStore, WritableStore} from './store';

/** UI extension slots provided by the terminal shell. */
export type UiSlot =
  | 'toolbar'
  | 'drawing-toolbar'
  | 'side-panel'
  | 'bottom-panel'
  | 'chart-overlay'
  | 'chart-context-menu'
  | 'chart-settings'
  | 'status-bar'
  | 'workspace';

/**
 * Feature lifecycle state.
 *
 * - `UNAVAILABLE`: cannot run: declared so, a dependency is missing, cyclic
 *   or not active yet, a required capability is missing, the contract
 *   version differs, or activation failed.
 * - `DISABLED`: declared off, turned off by the user, or not activated yet.
 * - `ENABLED`: active.
 * - `DEPRECATED`: active, with a planned removal (see `RemovalPlan`).
 * - `REMOVED`: never activates; its removal notes say what happened to
 *   saved data.
 */
export type FeatureLifecycle =
  'UNAVAILABLE' | 'DISABLED' | 'ENABLED' | 'DEPRECATED' | 'REMOVED';

/** Coarse permissions a feature declares; enforced again by the server. */
export type FeaturePermission =
  | 'market:read'
  | 'strategy:read'
  | 'strategy:write'
  | 'orders:read'
  | 'orders:intent'
  | 'risk:kill-switch'
  | 'audit:read';

/** Removal / deprecation plan carried by every manifest. */
export interface RemovalPlan {
  /** Version that deprecated the feature, if any. */
  deprecatedSince?: string;
  /** Replacement feature id, if any. */
  replacement?: string;
  /** How saved data is preserved when the feature is removed. */
  notes: string;
}

/** Static description of a feature. */
export interface FeatureManifest {
  /** Unique id, e.g. `drawing.fib-retracement`. */
  id: string;
  /** Semantic version. */
  version: string;
  /** Owning team or module. */
  owner: string;
  /** Human-readable name. */
  displayName: string;
  /** One-sentence purpose. */
  description: string;
  /** Slots the feature contributes to. */
  uiSlots: readonly UiSlot[];
  /** Capabilities required to enable it (see `CapabilitySet`). */
  requiredCapabilities?: readonly string[];
  /** Feature ids that must activate first. */
  dependencies?: readonly string[];
  /** Permissions requested. */
  permissions?: readonly FeaturePermission[];
  /** Version of the feature's persisted settings schema. */
  settingsSchemaVersion: number;
  /** Major version of `@joseph/contracts` the feature targets. */
  contractVersion: number;
  /** Declared lifecycle; defaults to ENABLED. */
  lifecycle?: FeatureLifecycle;
  /** Removal plan (mandatory for safe deletion). */
  removal: RemovalPlan;
}

/**
 * An attention badge on a slot contribution's tab: the host renders a
 * dot (and the label for assistive technology) while a badge is set.
 */
export interface SlotBadge {
  /** Accessible label, e.g. `2 unread agent turns`. */
  label: string;
  /** Visual tone; `attention` paints the dot hot, `neutral` cools it. */
  tone?: 'attention' | 'neutral';
}

/** A contribution of UI to a slot. `TView` is the host's component type. */
export interface SlotContribution<TView> {
  /** Unique id within the slot. */
  id: string;
  /** Tab or button title. */
  title: string;
  /** Sort order (ascending). */
  order: number;
  /** Optional icon name understood by the host. */
  icon?: string;
  /** Optional keyboard shortcut hint shown in tooltips. */
  shortcut?: string;
  /**
   * Attention badge shown on the contribution's tab (additive field);
   * hosts render it while it is set, and hosts without badge support
   * ignore it. Features update it through `SlotRegistry.setBadge`.
   */
  badge?: SlotBadge;
  /** Host component rendering the contribution. */
  view: TView;
  /**
   * Contributing feature id. Set by the registry (additive field); hosts use
   * it to hand the view its owning feature's scoped context.
   */
  featureId?: string;
}

/** A command that features and hotkeys can invoke. */
export interface CommandSpec {
  /** Unique id, e.g. `ticket.open`. */
  id: string;
  /** Human-readable title for menus and the command palette. */
  title: string;
  /**
   * Executes the command.
   * @param args Command-specific argument.
   * @return Optional promise for async commands.
   */
  run(args?: unknown): void | Promise<void>;
}

/** Command registry. */
export interface CommandRegistry {
  /**
   * Registers a command.
   * @param command Command specification.
   * @return Disposer that unregisters the command.
   * @throws `Error` when the id is already registered.
   */
  register(command: CommandSpec): Disposer;
  /**
   * Executes a command by id.
   * @param id Command id.
   * @param args Optional argument.
   * @return Promise resolving when the command finishes; it rejects with
   *     the command's own error, or with an `Error` when the command does
   *     not exist.
   */
  execute(id: string, args?: unknown): Promise<void>;
  /**
   * Lists registered commands.
   * @return Command specs sorted by title.
   */
  list(): readonly CommandSpec[];
}

/** Hotkey registry; combos look like `alt+t`, `mod+z`, `shift+mod+z`. */
export interface HotkeyRegistry {
  /**
   * Binds a key combo to a command.
   * @param combo Key combo; it is normalized, so `Ctrl+K` equals `mod+k`.
   * @param commandId Command to run.
   * @return Disposer that removes the binding.
   * @throws `Error` when the combo is already bound.
   */
  bind(combo: string, commandId: string): Disposer;
}

/** Slot registry. */
export interface SlotRegistry<TView> {
  /**
   * Contributes UI to a slot.
   * @param slot Slot name.
   * @param contribution Contribution.
   * @return Disposer that removes the contribution.
   * @throws `Error` when the slot already has a contribution with that id.
   */
  contribute(slot: UiSlot, contribution: SlotContribution<TView>): Disposer;
  /**
   * Observes a slot's contributions.
   * @param slot Slot name.
   * @return Store of contributions sorted by `order`, then by id.
   */
  observe(slot: UiSlot): ReadableStore<ReadonlyArray<SlotContribution<TView>>>;
  /**
   * Replaces a contribution's badge (additive; hosts may not support
   * it, so the method is optional and a no-op for an unknown id).
   * @param slot Slot name.
   * @param id Contribution id.
   * @param badge New badge, or null to clear it.
   */
  setBadge?(slot: UiSlot, id: string, badge: SlotBadge | null): void;
}

/** In-app events exchanged between features. */
export interface TerminalEventMap {
  /** Secondary click on a chart price (opens chart-trading menus). */
  'chart.contextMenu': {
    chartId: string;
    instrumentId: InstrumentId;
    price: number;
    timeMs: number | null;
    /**
     * The overlay line or tag that was right-clicked (additive; absent or
     * null on the bare chart), so a feature can offer its own menu.
     */
    overlay?: {layerId: string; modelId: string} | null;
  };
  /** Draggable overlay released on a chart. */
  'chart.overlayDragEnd': {
    chartId: string;
    layerId: string;
    modelId: string;
    price: number;
  };
  /**
   * Draggable overlay line, its axis label (`onScale`) or its tag clicked
   * without moving.
   */
  'chart.overlayClick': {
    chartId: string;
    layerId: string;
    modelId: string;
    onScale: boolean;
  };
  /** A button on an overlay tag pressed, e.g. × to cancel an order. */
  'chart.overlayAction': {
    chartId: string;
    instrumentId: InstrumentId;
    layerId: string;
    modelId: string;
    actionId: string;
  };
  /**
   * The pointer moved over a chart: the price under it, or null when it
   * left the price pane (Alt+A creates an alert there).
   */
  'chart.pointer': {
    chartId: string;
    instrumentId: InstrumentId;
    timeframe: Timeframe;
    price: number | null;
  };
  /** Request to create an alert on a study shown on a chart. */
  'study.addAlert': StudyAlertRequest;
  /** Request to focus an exact signal's instrument and bar on the chart. */
  'signal.focus': {
    instrumentId: InstrumentId;
    timeframe: Timeframe;
    timeMs: number;
  };
  /**
   * The watchlist that the star in symbol search adds to, published by the
   * watchlist feature whenever it or its instruments change; `watchlistId`
   * is null when no list is open.
   */
  'watchlist.active': ActiveWatchlist;
  /** Request to open the order ticket prefilled. */
  'ticket.open': {
    instrumentId: InstrumentId;
    side?: 'buy' | 'sell';
    orderType?: 'market' | 'limit' | 'stop_market';
    price?: string;
  };
  /**
   * Request to open one multi-run's aggregate report in the Multi
   * Report panel; emitted by any surface listing multi-runs.
   */
  'multi-backtest.openReport': {
    /** Multi-run id to open. */
    runId: string;
  };
  /**
   * Request to open a stored single-run Strategy Report from a
   * multi-run's per-symbol row; the instrument supports the chart
   * fallback.
   */
  'strategy.openSavedRun': {
    /** Stored single-run id. */
    runId: string;
    /** Instrument of the stored run, for the chart fallback. */
    instrumentId?: string;
  };
}

/**
 * A study on a chart offered as an alert condition: its script pinned with
 * the inputs it runs with, and what it can alert on.
 */
export interface StudyAlertRequest {
  /** Chart showing the study. */
  chartId: string;
  /** Chart instrument. */
  instrumentId: InstrumentId;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Display name, e.g. `RSI`. */
  name: string;
  /** Script id (catalog id or owned slug). */
  scriptId: string;
  /** 0 for catalog scripts, else the pinned owned version. */
  version: number;
  /** Inputs the study runs with (the alert job's inputs snapshot). */
  inputs: Readonly<Record<string, unknown>>;
  /** Plot names of its latest run, in order. */
  plots: readonly string[];
  /** Declared Pine `alertcondition()` titles. */
  alertconditions: readonly string[];
  /** Whether the script is Pine (it may call `alert()`). */
  pine: boolean;
}

/** The open watchlist, as the shell's symbol search sees it. */
export interface ActiveWatchlist {
  /** List id, or null when no list is open. */
  watchlistId: string | null;
  /** List name (empty without a list). */
  name: string;
  /** Instruments of every section, in order. */
  instrumentIds: readonly string[];
}

/** Typed event bus. */
export interface EventBus {
  /**
   * Publishes an event to every handler; a throwing handler does not stop
   * the others.
   * @param type Event type.
   * @param payload Event payload.
   */
  emit<K extends keyof TerminalEventMap>(
    type: K,
    payload: TerminalEventMap[K]
  ): void;
  /**
   * Subscribes to an event.
   * @param type Event type.
   * @param handler Called with each payload of that type.
   * @return Disposer that unsubscribes the handler.
   */
  on<K extends keyof TerminalEventMap>(
    type: K,
    handler: (payload: TerminalEventMap[K]) => void
  ): Disposer;
}

/** Current user selection shared across features (read model). */
export interface TerminalSelection {
  /** Active chart id. */
  chartId: string;
  /** Instrument on the active chart. */
  instrumentId: InstrumentId;
  /** Timeframe on the active chart. */
  timeframe: Timeframe;
  /** Feed policy of the active chart. */
  feedMode: FeedMode;
  /** Selected trading account, if any. */
  accountId: string | null;
  /** Order mode selected in the UI (LIVE is never selectable by default). */
  orderMode: OrderMode;
  /**
   * Whether the active chart is in bar replay. Trading features must not
   * place or change orders from a replayed chart.
   */
  replay?: boolean;
}

/**
 * Capabilities known to the shell: `demo`, `market`, `strategy`,
 * `execution`, `user-stream`, `venue:<id>:<capability>`.
 */
export interface CapabilitySet {
  /** Capability names present. */
  readonly names: ReadonlySet<string>;
}

/** Toast notifications. */
export interface Notifier {
  /**
   * Shows a notification.
   * @param message Plain-language message.
   * @param tone Visual tone.
   */
  notify(
    message: string,
    tone?: 'info' | 'success' | 'warning' | 'error'
  ): void;
}

/** Per-feature persisted settings with schema versioning. */
export interface FeatureSettingsStore {
  /**
   * Reads settings, migrating older versions via the provided migrator.
   * @param fallback Returned when nothing usable is stored: no value, a
   *     newer version, an older version without `migrate`, or a `migrate`
   *     that throws.
   * @param migrate Converts a stored value of an older version; its result
   *     is written back under the current version.
   * @return Settings value.
   */
  read<T>(fallback: T, migrate?: (stored: unknown, version: number) => T): T;
  /**
   * Writes settings tagged with the manifest's settings version.
   * @param value JSON-compatible settings value.
   */
  write<T>(value: T): void;
}

/** Overlay layers a feature publishes per chart. */
export interface ChartLayerRegistry {
  /**
   * Publishes a dynamic overlay layer provider. The chart host calls
   * `provide` for each mounted chart and re-renders whenever the returned
   * store changes.
   * @param provider Builds a layer store for a chart.
   * @return Disposer removing the layer from all charts.
   */
  register(
    provider: (chart: {
      chartId: string;
      instrumentId: InstrumentId;
      timeframe: Timeframe;
      atMs?: number | null;
    }) => ReadableStore<OverlayLayer | null>
  ): Disposer;
}

/** Everything a feature may use; nothing else is reachable. */
export interface FeatureContext<TView> {
  /** Activating feature id. */
  readonly featureId: string;
  /** Injected backend clients (HTTP or DEMO). */
  readonly clients: BackendClients;
  /** Shared selection (read-only; request changes with `select`). */
  readonly selection: ReadableStore<TerminalSelection>;
  /**
   * Requests a selection change (e.g. clicking a watchlist row).
   * @param patch Fields to change.
   */
  select(
    patch: Partial<
      Pick<TerminalSelection, 'instrumentId' | 'timeframe' | 'accountId'>
    >
  ): void;
  /** Capabilities. */
  readonly capabilities: ReadableStore<CapabilitySet>;
  /** Commands. */
  readonly commands: CommandRegistry;
  /** Hotkeys. */
  readonly hotkeys: HotkeyRegistry;
  /** UI slots. */
  readonly slots: SlotRegistry<TView>;
  /** Chart overlay layers. */
  readonly chartLayers: ChartLayerRegistry;
  /** Event bus. */
  readonly events: EventBus;
  /** Notifications. */
  readonly notifier: Notifier;
  /**
   * Session calendars (exchange sessions from the engine or DEMO) for
   * calendar-aware bar boundaries and market hours.
   */
  readonly calendars: SessionCalendarCache;
  /** Persisted settings for this feature. */
  readonly settings: FeatureSettingsStore;
}

/** A vetted terminal feature. */
export interface TerminalFeature<TView> {
  /** Static manifest. */
  readonly manifest: FeatureManifest;
  /**
   * Activates the feature.
   * @param ctx Scoped context; the registry also disposes every registration
   *     made through it when the feature deactivates.
   * @return Disposer (mandatory) removing everything the feature registered.
   */
  activate(ctx: FeatureContext<TView>): Disposer | Promise<Disposer>;
}

/** Registry entry state observable by the shell (e.g. a features panel). */
export interface FeatureStatus {
  /** Feature id. */
  id: string;
  /** Effective lifecycle state. */
  lifecycle: FeatureLifecycle;
  /** Why the feature is not enabled, if applicable. */
  reason: string | null;
}

/** Writable store alias re-exported for hosts. */
export type FeatureStatusStore = WritableStore<readonly FeatureStatus[]>;
