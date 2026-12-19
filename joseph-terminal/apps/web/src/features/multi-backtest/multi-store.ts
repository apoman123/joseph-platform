/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview State of the multi-backtest side panel: the instrument
 * selection, the group catalogue with the chips' resolution stamps, the
 * script bar and the properties settings, the launch that starts a
 * multi-run the progress view polls and its cancel control. The Multi
 * Report view reads the deep-linked run id from this store; the
 * side-panel history list keeps its own state.
 */

import {
  ApiError,
  type BackendClients,
  type InstrumentGroupList,
  type MultiRunRequest,
  type StrategyScript,
  type StudyStrategySettings,
  type Timeframe,
} from '@joseph/contracts';
import {createStore, type ReadableStore} from '@joseph/feature-registry';
import {runFieldsOf, type StrategyArgs} from '../strategy/strategy-properties';
import {errorMessage} from '../trading/ui/hooks';
import {instrumentsOf} from '../watchlist/sections';

/** One group chip's resolution stamp, as the picker labels it. */
export interface ChipResolution {
  /** Members the resolver answered with. */
  count: number;
  /** When the resolver resolved the group, UTC epoch ms. */
  resolvedAtMs: number;
}

/** Observable state of the multi-backtest side panel. */
export interface MultiStoreState {
  /** Multi-run id the shell was asked to report on, or null. */
  requestedRunId: string | null;
  /** Strategy scripts the catalogue offered, empty before they load. */
  scripts: StrategyScript[];
  /** Message of the last failed script-catalogue request, or null. */
  scriptsError: string | null;
  /** Selected script id, or null. */
  scriptId: string | null;
  /** Chart timeframe of every instrument run. */
  tf: Timeframe;
  /** Maximum closed bars per instrument run, clamped to 50–2000. */
  bars: number;
  /** Selected instrument ids, in add order, de-duplicated. */
  selection: string[];
  /** Group catalogue, or null before it loads. */
  groups: InstrumentGroupList | null;
  /** Message of the last failed picker request, or null. */
  pickerError: string | null;
  /** Resolution stamp per group id the picker resolved. */
  resolutions: Readonly<Record<string, ChipResolution>>;
  /** Membership cap of the top-N chip control, or null. */
  topN: number | null;
  /** Settings the properties dialog applied, or null before it runs. */
  settings: StudyStrategySettings | null;
  /** Whether the properties dialog is open. */
  dialogOpen: boolean;
  /** Whether a launch is in flight. */
  launching: boolean;
  /** Message of the last refused or failed launch, or null. */
  launchError: string | null;
  /** Whether a cancel of the tracked run is in flight. */
  cancelling: boolean;
  /** Message of the last failed cancel, or null. */
  cancelError: string | null;
  /** Multi-run id the progress view polls, or null. */
  activeRunId: string | null;
}

/** The side panel's store: observable state plus its mutators. */
export interface MultiStore {
  /** Observable state. */
  readonly state: ReadableStore<MultiStoreState>;
  /** Records the run a `multi-backtest.openReport` deep link asked for. */
  openRun(runId: string): void;
  /** Loads the strategy catalogue and preselects its first enabled script. */
  loadScripts(): Promise<void>;
  /** Selects the script the runs use. */
  selectScript(scriptId: string): void;
  /** Sets the chart timeframe of the runs. */
  setTimeframe(tf: Timeframe): void;
  /** Sets the closed-bars limit, clamped like the strategy panel's. */
  setBars(bars: number): void;
  /** Adds or removes one instrument from the selection. */
  toggleInstrument(instrumentId: string): void;
  /** Removes one instrument from the selection. */
  removeInstrument(instrumentId: string): void;
  /** Appends instruments, keeping the selection de-duplicated. */
  addInstruments(instrumentIds: readonly string[]): void;
  /** Empties the selection. */
  clearSelection(): void;
  /** Loads the group catalogue behind the chips. */
  loadGroups(): Promise<void>;
  /** Resolves one group chip and folds its members into the selection. */
  resolveChip(groupId: string): Promise<void>;
  /** Sets the top-N chip control's membership cap. */
  setTopN(topN: number | null): void;
  /** Appends one watchlist's instruments to the selection. */
  importWatchlist(watchlistId: string): Promise<void>;
  /** Opens the properties dialog. */
  openDialog(): void;
  /** Closes the properties dialog without changes. */
  closeDialog(): void;
  /** Saves the properties dialog's settings (null resets to script values). */
  applySettings(settings: StudyStrategySettings | null): void;
  /** Launches the selection as a multi-run and starts polling it. */
  launch(): Promise<void>;
  /** Cancels the tracked multi-run while it works. */
  cancelRun(): Promise<void>;
}

/**
 * Returns the de-duplicated ids, first occurrence first.
 * @param ids Candidate ids.
 * @return Unique ids in order.
 */
function dedupe(ids: readonly string[]): string[] {
  return [...new Set(ids)];
}

/**
 * Turns a launch failure into the panel's user-facing message: the
 * engine's own wording for the 409 running cap and the 422 refusals,
 * bare for everything else.
 * @param err The thrown value.
 * @return Message to show.
 */
function launchErrorText(err: unknown): string {
  const message = errorMessage(err);
  if (err instanceof ApiError && err.status === 409) {
    return `The engine will not start another run yet: ${message}`;
  }
  if (err instanceof ApiError && err.status === 422) {
    return `The engine refused the run: ${message}`;
  }
  return message;
}

/**
 * Returns the dialog's property overrides for the multi-run request.
 *
 * A multi-run pools equity raw in its `account_currency` and carries no
 * currency rate feeds, so the base currency does not ride along as a
 * strategy `currency` property (the engine would try to convert at rates
 * the request cannot carry); it reaches the runs as the request's
 * `account_currency` instead. Every other override passes through to
 * every instrument run.
 * @param properties The overrides `runFieldsOf` gathered, or undefined.
 * @return The overrides to send as `strategy_properties`, or undefined
 *     when none are left.
 */
function strategyPropertiesOf(
  properties: StrategyArgs | undefined
): StrategyArgs | undefined {
  const rest: StrategyArgs = {};
  for (const [key, value] of Object.entries(properties ?? {})) {
    if (key !== 'currency') rest[key] = value;
  }
  return Object.keys(rest).length > 0 ? rest : undefined;
}

/**
 * Builds the `POST /v1/backtests/multi` request of a launch.
 *
 * The range and the property overrides come from the applied properties
 * dialog through `runFieldsOf`: the overrides ride into every instrument
 * run as `strategy_properties` (`strategyPropertiesOf` holds the base
 * currency back — it pools as `account_currency` instead), while the
 * fields the multi-run request carries on its own reach it directly:
 * `initial_equity` from the capital override, `commission_bps` from a
 * percent commission (an unchanged type is TradingView's percent
 * default; 1% is exactly 100 bps) and `account_currency` from a set
 * base currency.
 * @param state State at launch time.
 * @param scriptId The selected script id.
 * @return The request.
 */
function requestOf(state: MultiStoreState, scriptId: string): MultiRunRequest {
  const settings = state.settings ?? undefined;
  const range = runFieldsOf(settings);
  const properties = settings?.properties ?? {};
  const capital = properties.initial_capital;
  const commission = properties.commission_value;
  const commissionType = properties.commission_type ?? 'percent';
  const currency = properties.currency;
  const strategyProperties = strategyPropertiesOf(range.strategy_properties);
  return {
    script_id: scriptId,
    tf: state.tf,
    limit: state.bars,
    instrument_ids: [...state.selection],
    ...(range.from_ms !== undefined ? {from_ms: range.from_ms} : {}),
    ...(range.to_ms !== undefined ? {to_ms: range.to_ms} : {}),
    ...(strategyProperties !== undefined
      ? {strategy_properties: strategyProperties}
      : {}),
    ...(typeof capital === 'number' && capital > 0
      ? {initial_equity: capital}
      : {}),
    ...(commissionType === 'percent' &&
    typeof commission === 'number' &&
    commission >= 0
      ? {commission_bps: commission * 100}
      : {}),
    ...(typeof currency === 'string' && currency !== ''
      ? {account_currency: currency}
      : {}),
  };
}

/**
 * Creates the side panel's store over the injected clients.
 * @param clients Backend clients of the feature context.
 * @return The store.
 */
export function createMultiStore(clients: BackendClients): MultiStore {
  const state = createStore<MultiStoreState>({
    requestedRunId: null,
    scripts: [],
    scriptsError: null,
    scriptId: null,
    tf: '1h',
    bars: 500,
    selection: [],
    groups: null,
    pickerError: null,
    resolutions: {},
    topN: null,
    settings: null,
    dialogOpen: false,
    launching: false,
    launchError: null,
    cancelling: false,
    cancelError: null,
    activeRunId: null,
  });
  const patch = (next: Partial<MultiStoreState>) =>
    void state.update(current => ({...current, ...next}));
  const failPicker = (err: unknown) =>
    void patch({pickerError: errorMessage(err)});
  const addInstruments = (instrumentIds: readonly string[]) =>
    void state.update(current => ({
      ...current,
      selection: dedupe([...current.selection, ...instrumentIds]),
    }));
  return {
    state,
    openRun(runId: string): void {
      patch({requestedRunId: runId});
    },
    async loadScripts(): Promise<void> {
      try {
        const {scripts} = await clients.strategy.listStrategyScripts();
        state.update(current => ({
          ...current,
          scripts,
          scriptsError: null,
          scriptId:
            current.scriptId ??
            scripts.find(row => row.enabled)?.script_id ??
            null,
        }));
      } catch (err) {
        patch({scriptsError: errorMessage(err)});
      }
    },
    selectScript(scriptId: string): void {
      patch({scriptId});
    },
    setTimeframe(tf: Timeframe): void {
      patch({tf});
    },
    setBars(bars: number): void {
      patch({bars: Math.min(2000, Math.max(50, Math.round(bars) || 500))});
    },
    toggleInstrument(instrumentId: string): void {
      state.update(current => ({
        ...current,
        selection: current.selection.includes(instrumentId)
          ? current.selection.filter(id => id !== instrumentId)
          : [...current.selection, instrumentId],
      }));
    },
    removeInstrument(instrumentId: string): void {
      state.update(current => ({
        ...current,
        selection: current.selection.filter(id => id !== instrumentId),
      }));
    },
    addInstruments,
    clearSelection(): void {
      patch({selection: []});
    },
    async loadGroups(): Promise<void> {
      try {
        const groups = await clients.multi.listInstrumentGroups();
        patch({groups, pickerError: null});
      } catch (err) {
        failPicker(err);
      }
    },
    async resolveChip(groupId: string): Promise<void> {
      const {topN} = state.get();
      try {
        const resolved = await clients.multi.resolveGroup(
          groupId,
          topN ?? undefined
        );
        state.update(current => ({
          ...current,
          selection: dedupe([...current.selection, ...resolved.members]),
          resolutions: {
            ...current.resolutions,
            [groupId]: {
              count: resolved.members.length,
              resolvedAtMs: resolved.resolved_at_ms,
            },
          },
          pickerError: null,
        }));
      } catch (err) {
        failPicker(err);
      }
    },
    setTopN(topN: number | null): void {
      patch({
        topN:
          topN !== null && (!Number.isFinite(topN) || topN < 1) ? null : topN,
      });
    },
    async importWatchlist(watchlistId: string): Promise<void> {
      try {
        const {watchlists} = await clients.watchlists.list();
        const list = watchlists.find(
          candidate => candidate.watchlist_id === watchlistId
        );
        if (!list) {
          patch({pickerError: `unknown watchlist ${watchlistId}`});
          return;
        }
        addInstruments(instrumentsOf(list));
      } catch (err) {
        failPicker(err);
      }
    },
    openDialog(): void {
      patch({dialogOpen: true});
    },
    closeDialog(): void {
      patch({dialogOpen: false});
    },
    applySettings(settings: StudyStrategySettings | null): void {
      patch({settings, dialogOpen: false});
    },
    async launch(): Promise<void> {
      const current = state.get();
      const scriptId = current.scriptId;
      if (
        scriptId === null ||
        current.selection.length === 0 ||
        current.launching
      ) {
        return;
      }
      patch({launching: true, launchError: null});
      try {
        const launch = await clients.multi.launchMultiRun(
          requestOf(current, scriptId)
        );
        patch({launching: false, activeRunId: launch.run_id});
      } catch (err) {
        patch({launching: false, launchError: launchErrorText(err)});
      }
    },
    async cancelRun(): Promise<void> {
      const current = state.get();
      if (current.activeRunId === null || current.cancelling) {
        return;
      }
      patch({cancelling: true, cancelError: null});
      try {
        await clients.multi.cancelMultiRun(current.activeRunId);
        patch({cancelling: false});
      } catch (err) {
        patch({cancelling: false, cancelError: errorMessage(err)});
      }
    },
  };
}
