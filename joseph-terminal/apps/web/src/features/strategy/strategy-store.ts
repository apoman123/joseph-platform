/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview State of the Python strategy panel: the selected Strategy
 * script and its inputs, backtests, activations, signals, source and the
 * stored history run opened from it.
 */

import type {
  BacktestRun,
  ScriptResult,
  Signal,
  StrategyActivation,
  StrategyActivationInput,
  StrategyScript,
  StudyStrategySettings,
  Timeframe,
} from '@joseph/contracts';
import {createStore, type WritableStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import type {WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {runFieldsOf} from './strategy-properties';

/** Request in flight. */
export type StrategyBusy =
  'load' | 'backtest' | 'activate' | 'activation' | 'source' | 'copy' | 'saved';

/** Modes an activation can request (AUTO_LIVE is refused by the engine). */
export type ActivationMode = NonNullable<StrategyActivationInput['mode']>;

/** Backtest properties (contract `ScriptRun`), shown in the Backtest tab. */
export interface StrategyProperties {
  /** Initial simulated cash in quote units; positive. */
  initialEquity: number;
  /** Commission in basis points per fill, 0 to 1000. */
  commissionBps: number;
  /** Adverse slippage in basis points per fill, 0 to 1000. */
  slippageBps: number;
}

/** The engine's defaults: 10,000 quote units, no commission, no slippage. */
export const DEFAULT_PROPERTIES: StrategyProperties = {
  initialEquity: 10_000,
  commissionBps: 0,
  slippageBps: 0,
};

/**
 * Bounds edited properties to the contract's ranges.
 * @param properties Edited values.
 * @return Values the engine accepts; a non-number keeps the default.
 */
export function boundProperties(
  properties: StrategyProperties
): StrategyProperties {
  const bps = (value: number, fallback: number) =>
    Number.isFinite(value) ? Math.min(1000, Math.max(0, value)) : fallback;
  const equity = properties.initialEquity;
  return {
    initialEquity:
      Number.isFinite(equity) && equity > 0
        ? Math.min(1e12, equity)
        : DEFAULT_PROPERTIES.initialEquity,
    commissionBps: bps(
      properties.commissionBps,
      DEFAULT_PROPERTIES.commissionBps
    ),
    slippageBps: bps(properties.slippageBps, DEFAULT_PROPERTIES.slippageBps),
  };
}

/** Panel state. */
export interface StrategyState {
  /** Built-in, plugin and owned strategies. */
  scripts: StrategyScript[];
  /** Whether owned Python source can execute (isolated Docker runner). */
  runtimeEnabled: boolean;
  /** Whether owned Rust source can execute (the build sandbox). */
  rustEnabled: boolean;
  /** Selected strategy id, or null before loading. */
  selectedId: string | null;
  /** Input values, starting from the selected strategy's defaults. */
  inputs: Record<string, unknown>;
  /** Closed bars per backtest run and activation pass. */
  bars: number;
  /** Initial capital, commission and slippage of backtests. */
  properties: StrategyProperties;
  /** Last backtest of the selected strategy, or null. */
  backtest: ScriptResult | null;
  /**
   * Strategy Properties of the panel's backtests by strategy id (saved in
   * the feature settings); a strategy without an entry uses its own.
   */
  strategySettings: Readonly<Record<string, StudyStrategySettings>>;
  /** The tenant's activations, newest first. */
  activations: StrategyActivation[];
  /** Whether PAPER/SHADOW entries reach the execution engine. */
  forwardingEnabled: boolean;
  /** Recent signals of the selected strategy. */
  signals: Signal[];
  /** Source of the selected strategy once loaded, or null. */
  source: string | null;
  /** The stored history run opened in the Strategy Report, or null. */
  saved: BacktestRun | null;
  /** Request in flight, or null. */
  busy: StrategyBusy | null;
  /** Last status message, or null. */
  message: {tone: 'info' | 'warning' | 'danger'; text: string} | null;
}

/** Store and actions of the panel. */
export interface StrategyController {
  /** State store. */
  state: WritableStore<StrategyState>;
  /**
   * Loads strategies, activations and signals.
   * @return Promise that never rejects; errors become `message`.
   */
  load(): Promise<void>;
  /**
   * Selects a strategy and resets the inputs to its defaults.
   * @param scriptId Strategy id.
   */
  select(scriptId: string): void;
  /**
   * Sets one input value.
   * @param name Input name.
   * @param value JSON value; undefined restores the declared default.
   */
  setInput(name: string, value: unknown): void;
  /** Restores the selected strategy's default inputs. */
  resetInputs(): void;
  /**
   * Sets the bars per run.
   * @param bars Closed bars, 50 to 2000.
   */
  setBars(bars: number): void;
  /**
   * Changes backtest properties.
   * @param patch Changed values; out-of-range values are bounded on run.
   */
  setProperties(patch: Partial<StrategyProperties>): void;
  /**
   * Saves the selected strategy's Strategy Properties for the panel's
   * backtests; null restores the script's values.
   * @param settings Properties, range and marks, or null.
   */
  setStrategySettings(settings: StudyStrategySettings | null): void;
  /**
   * Backtests the selected strategy on closed bars.
   * @param instrumentId Instrument.
   * @param tf Timeframe.
   * @return Promise that never rejects.
   */
  runBacktest(instrumentId: string, tf: Timeframe): Promise<void>;
  /**
   * Activates the selected strategy on future closed bars.
   * @param request Instrument, timeframe, mode and channels.
   * @return Promise that never rejects.
   */
  activate(request: {
    instrumentId: string;
    tf: Timeframe;
    mode: ActivationMode;
    channels: string[];
  }): Promise<void>;
  /**
   * Pauses, resumes or deletes an activation.
   * @param activationId Activation id.
   * @param action What to do.
   * @return Promise that never rejects.
   */
  change(
    activationId: string,
    action: 'pause' | 'resume' | 'delete'
  ): Promise<void>;
  /**
   * Loads the selected strategy's source.
   * @return Promise that never rejects.
   */
  loadSource(): Promise<void>;
  /**
   * Copies the selected strategy into an owned script.
   * @param newId New owned slug.
   * @return Promise that never rejects.
   */
  copy(newId: string): Promise<void>;
  /**
   * Opens a stored history run in the Strategy Report.
   * @param runId Run id.
   * @return Promise that never rejects.
   */
  openSaved(runId: string): Promise<void>;
  /**
   * Closes the stored history run opened in the Strategy Report.
   */
  closeSaved(): void;
}

/** Most strategies whose panel properties are kept. */
const MAX_SAVED_SETTINGS = 50;

/** Feature settings file (schema version 1). */
interface StrategySettingsFile {
  /** Strategy Properties of panel backtests by strategy id. */
  strategies: Record<string, StudyStrategySettings>;
}

/**
 * Reads the saved panel Strategy Properties defensively.
 * @param ctx Feature context with the settings store.
 * @return Settings by strategy id; malformed entries are dropped.
 */
function readSettings(
  ctx: WebFeatureContext
): Record<string, StudyStrategySettings> {
  const stored = ctx.settings.read<Partial<StrategySettingsFile>>({});
  const out: Record<string, StudyStrategySettings> = {};
  const strategies = stored.strategies;
  if (!strategies || typeof strategies !== 'object') return out;
  for (const [id, value] of Object.entries(strategies)) {
    if (
      value &&
      typeof value === 'object' &&
      typeof value.properties === 'object' &&
      typeof value.marks === 'object'
    ) {
      out[id] = value;
    }
  }
  return out;
}

/**
 * Reads the default input values of a strategy.
 * @param script Strategy, or undefined.
 * @return Defaults by input name.
 */
export function defaultInputs(
  script: StrategyScript | undefined
): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(script?.inputs ?? {}).map(([name, spec]) => [
      name,
      spec?.default ?? null,
    ])
  );
}

/**
 * Returns why `script` cannot run here, or null when it can. Catalog
 * scripts run in the engine process; owned scripts need their language's
 * runtime: Rust the build sandbox, Python the Docker runner, and Pine the
 * Market service itself. DEMO has no runtime at all.
 * @param script Selected strategy, or undefined before loading.
 * @param runtimeEnabled Whether the isolated Docker runner is enabled.
 * @param rustEnabled Whether the Rust script sandbox is enabled.
 * @param demo Whether the Terminal serves synthetic DEMO data.
 * @return The refusal sentence, or null when the strategy can run.
 */
export function runRefusal(
  script: StrategyScript | undefined,
  runtimeEnabled: boolean,
  rustEnabled: boolean,
  demo: boolean
): string | null {
  if (!script || script.origin !== 'tenant') return null;
  if (demo) {
    return translate(
      'Owned strategies need the market engine; DEMO never fabricates executed script results.',
      'features-other'
    );
  }
  if (script.language === 'rust') {
    return rustEnabled
      ? null
      : translate(
          'Running Rust needs the Rust script sandbox: set JOSEPH_SCRIPT_RUST_DIR to a writable directory with a wasm32 toolchain (README).',
          'features-other'
        );
  }
  // Pine runs in the Market service itself; it needs no runtime.
  if (script.language === 'pine') return null;
  return runtimeEnabled
    ? null
    : translate(
        'Execution requires JOSEPH_SCRIPT_RUNTIME=docker and the prebuilt runner image (README).',
        'features-other'
      );
}

/**
 * Creates the panel controller.
 * @param ctx Feature context with the strategy client.
 * @return Controller.
 */
export function createStrategyController(
  ctx: WebFeatureContext
): StrategyController {
  const state = createStore<StrategyState>({
    scripts: [],
    runtimeEnabled: false,
    rustEnabled: false,
    selectedId: null,
    inputs: {},
    bars: 500,
    properties: DEFAULT_PROPERTIES,
    backtest: null,
    strategySettings: readSettings(ctx),
    activations: [],
    forwardingEnabled: false,
    signals: [],
    source: null,
    saved: null,
    busy: null,
    message: null,
  });
  const client = ctx.clients.strategy;
  const patch = (next: Partial<StrategyState>) =>
    void state.update(s => ({...s, ...next}));
  const fail = (err: unknown) =>
    void patch({
      busy: null,
      message: {tone: 'danger', text: errorMessage(err)},
    });
  const selected = () => {
    const s = state.get();
    return s.scripts.find(row => row.script_id === s.selectedId);
  };
  const refreshActivity = async () => {
    const id = state.get().selectedId;
    const [list, signals] = await Promise.all([
      client.listActivations(),
      id
        ? client.listSignals({strategyId: id, limit: 20})
        : Promise.resolve({signals: []}),
    ]);
    patch({
      activations: list.activations,
      forwardingEnabled: list.forwarding_enabled,
      signals: signals.signals,
    });
  };
  return {
    state,
    async load() {
      patch({busy: 'load', message: null});
      try {
        const list = await client.listStrategyScripts();
        const current = state.get().selectedId;
        const keep = list.scripts.find(row => row.script_id === current);
        const first = keep ?? list.scripts[0];
        patch({
          scripts: list.scripts,
          runtimeEnabled: list.runtime_enabled,
          rustEnabled: list.rust_enabled === true,
          selectedId: first?.script_id ?? null,
          inputs: keep ? state.get().inputs : defaultInputs(first),
        });
        await refreshActivity();
        patch({busy: null});
      } catch (err) {
        fail(err);
      }
    },
    select(scriptId) {
      const script = state.get().scripts.find(r => r.script_id === scriptId);
      patch({
        selectedId: scriptId,
        inputs: defaultInputs(script),
        backtest: null,
        source: null,
        message: null,
      });
      void refreshActivity().catch(fail);
    },
    setInput(name, value) {
      const inputs = {...state.get().inputs};
      // A cleared field falls back to the declared default on the server.
      if (value === undefined) delete inputs[name];
      else inputs[name] = value;
      patch({inputs});
    },
    resetInputs() {
      patch({inputs: defaultInputs(selected())});
    },
    setBars(bars) {
      patch({bars: Math.min(2000, Math.max(50, Math.round(bars) || 500))});
    },
    setProperties(next) {
      patch({properties: {...state.get().properties, ...next}});
    },
    setStrategySettings(settings) {
      const id = state.get().selectedId;
      if (!id) return;
      const {[id]: _previous, ...rest} = state.get().strategySettings;
      // Keep the most recent entries so the stored settings stay bounded.
      const next = settings
        ? Object.fromEntries(
            [...Object.entries(rest), [id, settings] as const].slice(
              -MAX_SAVED_SETTINGS
            )
          )
        : rest;
      patch({strategySettings: next});
      ctx.settings.write<StrategySettingsFile>({strategies: next});
    },
    async runBacktest(instrumentId, tf) {
      const script = selected();
      if (!script) return;
      patch({busy: 'backtest', message: null});
      const properties = boundProperties(state.get().properties);
      try {
        const result = await client.backtestStrategy(script.script_id, {
          version: script.version || undefined,
          instrument_id: instrumentId,
          tf,
          limit: state.get().bars,
          inputs: state.get().inputs,
          initial_equity: properties.initialEquity,
          commission_bps: properties.commissionBps,
          slippage_bps: properties.slippageBps,
          ...runFieldsOf(state.get().strategySettings[script.script_id]),
        });
        patch({backtest: result, busy: null});
      } catch (err) {
        fail(err);
      }
    },
    async activate({instrumentId, tf, mode, channels}) {
      const script = selected();
      if (!script) return;
      patch({busy: 'activate', message: null});
      try {
        const created = await client.createActivation({
          script_id: script.script_id,
          version: script.version || undefined,
          instrument_ids: [instrumentId],
          tf,
          inputs: state.get().inputs,
          mode,
          channels: channels.slice(0, 8) as StrategyActivationInput['channels'],
          history_bars: state.get().bars,
        });
        await refreshActivity();
        patch({
          busy: null,
          message: {
            tone: 'info',
            text: `Activated ${created.name} in ${mode.replace('_', ' ').toLowerCase()} mode from the next closed bar. Deployments bind ${created.strategy_version_id}.`,
          },
        });
      } catch (err) {
        fail(err);
      }
    },
    async change(activationId, action) {
      patch({busy: 'activation', message: null});
      try {
        if (action === 'pause') await client.pauseActivation(activationId);
        else if (action === 'resume') {
          await client.resumeActivation(activationId);
        } else await client.deleteActivation(activationId);
        await refreshActivity();
        patch({busy: null});
      } catch (err) {
        fail(err);
      }
    },
    async loadSource() {
      const script = selected();
      if (!script) return;
      patch({busy: 'source', message: null});
      try {
        patch({
          source: await client.getStrategySource(script.script_id),
          busy: null,
        });
      } catch (err) {
        fail(err);
      }
    },
    async copy(newId) {
      const script = selected();
      if (!script) return;
      patch({busy: 'copy', message: null});
      try {
        const saved = await client.copyStrategy(script.script_id, newId);
        const list = await client.listStrategyScripts();
        patch({
          scripts: list.scripts,
          busy: null,
          message: {
            tone: 'info',
            text: `Copied to your script ${saved.script_id} (version ${saved.version}). Edit it in the script editor.`,
          },
        });
      } catch (err) {
        fail(err);
      }
    },
    async openSaved(runId) {
      patch({busy: 'saved', message: null});
      try {
        patch({saved: await client.getBacktestRun(runId), busy: null});
      } catch (err) {
        fail(err);
      }
    },
    closeSaved() {
      patch({saved: null});
    },
  };
}
