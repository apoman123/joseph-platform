/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO implementation of `StrategyClient`: the built-in
 * Strategy scripts as display data, synthetic DEMO backtests, in-memory
 * activations (AUTO_LIVE is always rejected), fixture signals and a small
 * seeded run history. DEMO has no Python runtime; nothing here implements
 * a strategy.
 */

import {
  ApiError,
  isStrategyReport,
  type AlertSubscription,
  type AlertDelivery,
  type AlertSubscriptionList,
  type BacktestRun,
  type BacktestRunItem,
  type BacktestRunList,
  type ErrorCode,
  type ScriptResult,
  type ScriptRun,
  type ScriptVersion,
  type Signal,
  type SignalList,
  type SignalQuery,
  type StrategyActivation,
  type StrategyActivationInput,
  type StrategyActivationList,
  type StrategyClient,
  type StrategyScript,
  type StrategyScriptList,
  type WalkForwardRequest,
  type WalkForwardResponse,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {
  DEMO_BUILTIN_STRATEGIES,
  demoBacktest,
  demoStrategyCandles,
} from './demo-strategy-catalog';
import {
  DEMO_SAMPLE_STRATEGY,
  DEMO_SAMPLE_STRATEGY_ID,
  demoMintick,
  runDemoSample,
} from './demo-sample-strategy';
import {createDemoSignals} from './demo-signals';

/** Options of the DEMO strategy client. */
export interface DemoStrategyOptions {
  /** Clock in epoch ms (UTC; defaults to `Date.now`). */
  now?: () => number;
  /** Signal fixtures, copied; defaults to `createDemoSignals(now())`. */
  signals?: Signal[];
}

/**
 * Explanation of the AUTO_LIVE refusal, as the market engine words it:
 * the English source, which `translate` renders at throw time.
 */
const AUTO_LIVE_REFUSAL =
  'AUTO_LIVE cannot be activated from the market engine. Create an execution-engine deployment for one account with limits, then give explicit scoped consent; live trading is disabled by default.';

/** One day in milliseconds; the seeded history spaces its runs by it. */
const DAY_MS = 86_400_000;

/** Instrument of the seeded DEMO history runs. */
const DEMO_HISTORY_INSTRUMENT = 'mock:perp:BTCUSD';

/** Timeframe of the seeded DEMO history runs. */
const DEMO_HISTORY_TF = '1h';

/**
 * Builds an `ApiError` with a contract error body.
 * @param status HTTP status code.
 * @param code Contract error code.
 * @param message User-facing message.
 * @return Error for the caller to throw.
 */
function apiError(status: number, code: ErrorCode, message: string): ApiError {
  return new ApiError(status, {
    code,
    message,
    trace_id: 'demo',
    retryable: false,
    field_errors: [],
  });
}

/**
 * Drops the stored report and settings of a run for a list row.
 * @param run Stored run.
 * @return The list row.
 */
function historyItem(run: BacktestRun): BacktestRunItem {
  const {settings: _settings, inputs: _inputs, report: _report, ...item} = run;
  return item;
}

/**
 * DEMO strategy service: built-in strategy descriptions, synthetic
 * backtests, in-memory activations, fixture signals and a seeded sample
 * run history. Nothing survives the session.
 */
export class DemoStrategyClient implements StrategyClient {
  private readonly now: () => number;
  private readonly signals: Signal[];
  private readonly signalListeners = new Set<(signal: Signal) => void>();
  private readonly subscriptions = new Map<string, AlertSubscription>();
  private readonly owned = new Map<string, StrategyScript>();
  private readonly activations = new Map<string, StrategyActivation>();
  private readonly history = new Map<string, BacktestRun>();
  private seeded = false;
  private sequence = 0;

  /**
   * Creates the client.
   * @param options Clock and signal fixtures.
   */
  constructor(options: DemoStrategyOptions = {}) {
    this.now = options.now ?? Date.now;
    this.signals = [...(options.signals ?? createDemoSignals(this.now()))];
  }

  /**
   * Subscribes to emitted signals (used by `DemoUserStream`).
   * @param listener Called with each signal `emitSignal` adds.
   * @return Unsubscribe function.
   */
  onSignal(listener: (signal: Signal) => void): () => void {
    this.signalListeners.add(listener);
    return () => {
      this.signalListeners.delete(listener);
    };
  }

  /**
   * Adds a DEMO signal and notifies stream listeners.
   * @param signal Signal, put first in the list.
   */
  emitSignal(signal: Signal): void {
    this.signals.unshift(signal);
    for (const listener of [...this.signalListeners]) {
      listener(signal);
    }
  }

  /**
   * Finds a built-in or DEMO-owned strategy.
   * @param scriptId Strategy id.
   * @return The strategy.
   * @throws `ApiError` (404 `NOT_FOUND`) for unknown ids.
   */
  private strategy(scriptId: string): StrategyScript {
    const found =
      DEMO_BUILTIN_STRATEGIES.find(s => s.script_id === scriptId) ??
      (scriptId === DEMO_SAMPLE_STRATEGY_ID ? DEMO_SAMPLE_STRATEGY : null) ??
      this.owned.get(scriptId);
    if (!found) {
      throw apiError(404, 'NOT_FOUND', `strategy ${scriptId} not found`);
    }
    return found;
  }

  /**
   * Lists the built-in strategies and DEMO copies.
   * @return Strategies; owned source cannot run in DEMO.
   */
  async listStrategyScripts(): Promise<StrategyScriptList> {
    return {
      scripts: [
        ...DEMO_BUILTIN_STRATEGIES,
        DEMO_SAMPLE_STRATEGY,
        ...this.owned.values(),
      ],
      runtime_enabled: false,
    };
  }

  /**
   * Explains where the source lives: DEMO has no Python runtime.
   * @param scriptId Strategy id.
   * @return A clearly labelled DEMO placeholder, never strategy code.
   */
  async getStrategySource(scriptId: string): Promise<string> {
    const strategy = this.strategy(scriptId);
    return `# DEMO: ${strategy.title} (${strategy.script_id}).\n# The public Python source is served by the market engine; connect it to read, copy and run this script.\n`;
  }

  /**
   * Records an in-memory DEMO copy of a strategy.
   * @param scriptId Strategy to copy.
   * @param newId New owned slug.
   * @return DEMO version 1.
   * @throws `ApiError` (422 `VALIDATION_FAILED`) for an invalid slug, (409
   *     `CONFLICT`) when it exists.
   */
  async copyStrategy(scriptId: string, newId: string): Promise<ScriptVersion> {
    const original = this.strategy(scriptId);
    if (!/^[a-z][a-z0-9-]{0,62}$/.test(newId)) {
      throw apiError(
        422,
        'VALIDATION_FAILED',
        'Script ids are lowercase letters, digits and dashes.'
      );
    }
    if (this.owned.has(newId)) {
      throw apiError(409, 'CONFLICT', `script ${newId} already exists`);
    }
    const title = `${original.title} (copy)`;
    this.owned.set(newId, {
      ...original,
      script_id: newId,
      origin: 'tenant',
      title,
      version: 1,
    });
    return {
      script_id: newId,
      kind: 'strategy',
      name: title,
      source: await this.getStrategySource(scriptId),
      overlay: true,
      defaults: {},
      libraries: {},
      requests: {},
      version: 1,
      source_hash: 'demo',
      created_at_ms: this.now(),
    };
  }

  /**
   * Runs the DEMO sample strategy, with its Strategy Report, or builds a
   * synthetic DEMO backtest of a built-in, which says nothing about it.
   * @param scriptId Strategy id.
   * @param request Instrument, timeframe, bar count, range and properties.
   * @return DEMO-labelled result.
   */
  async backtestStrategy(
    scriptId: string,
    request: ScriptRun
  ): Promise<ScriptResult> {
    this.strategy(scriptId);
    if (scriptId === DEMO_SAMPLE_STRATEGY_ID) {
      return runDemoSample({
        instrumentId: request.instrument_id,
        tf: request.tf,
        candles: demoStrategyCandles(request, this.now()),
        inputs: request.inputs ?? {},
        properties: request.strategy_properties,
        mintick: demoMintick(request.instrument_id),
      });
    }
    return demoBacktest(scriptId, request, this.now());
  }

  /**
   * Refuses walk-forward validation: the fold splits, the warmed slice
   * runs and the robustness score are the market engine's, and DEMO has
   * no engine to run them on.
   * @param request The validation the caller asked for.
   * @return Rejected promise without a fabricated validation.
   * @throws Error explaining that the market engine must be connected.
   */
  async walkForward(request: WalkForwardRequest): Promise<WalkForwardResponse> {
    throw new Error(
      `Walk-forward validation of ${request.script_id} runs on the market engine; connect it to validate the strategy out-of-sample. DEMO mode does not simulate the folds.`
    );
  }

  /**
   * Seeds the history once: three sample-strategy runs a day apart, so
   * the History tab has something to open and compare in DEMO. The runs
   * are DEMO-labelled like every other DEMO result.
   */
  private seedHistory(): void {
    if (this.seeded) return;
    this.seeded = true;
    const grids = [
      {fast: 9, slow: 21},
      {fast: 5, slow: 20},
      {fast: 15, slow: 30},
    ];
    grids.forEach((inputs, index) => {
      const request: ScriptRun = {
        instrument_id: DEMO_HISTORY_INSTRUMENT,
        tf: DEMO_HISTORY_TF,
        limit: 300,
        inputs,
      };
      const result = runDemoSample({
        instrumentId: request.instrument_id,
        tf: request.tf,
        candles: demoStrategyCandles(request, this.now()),
        inputs,
        properties: null,
        mintick: demoMintick(request.instrument_id),
      });
      const runId = `run_demo_${index + 1}`;
      const stored = result.pine?.strategy;
      const output = isStrategyReport(stored) ? stored : null;
      this.history.set(runId, {
        run_id: runId,
        script_id: DEMO_SAMPLE_STRATEGY_ID,
        version: 0,
        language: 'pine',
        instrument_id: request.instrument_id,
        timeframe: request.tf,
        created_at_ms: this.now() - (grids.length - 1 - index) * DAY_MS,
        settings: {limit: 300, initial_equity: 10_000},
        inputs,
        summary: {
          ...(result.metrics ?? {}),
          ...(output
            ? {
                return_pct: output.report.all.net_profit_pct,
                trade_count: output.report.all.total_trades,
              }
            : {}),
        },
        report: output ?? {},
      });
    });
  }

  /**
   * Lists the seeded DEMO history, newest first.
   * @return History rows with their Summary.
   */
  async listBacktestRuns(): Promise<BacktestRunList> {
    this.seedHistory();
    return {
      runs: [...this.history.values()]
        .sort((a, b) => b.created_at_ms - a.created_at_ms)
        .map(historyItem),
    };
  }

  /**
   * Reads one seeded DEMO run.
   * @param runId Run id.
   * @return The stored run.
   */
  async getBacktestRun(runId: string): Promise<BacktestRun> {
    this.seedHistory();
    const run = this.history.get(runId);
    if (!run) {
      throw apiError(404, 'NOT_FOUND', `unknown backtest run ${runId}`);
    }
    return {...run};
  }

  /**
   * Deletes one seeded DEMO run.
   * @param runId Run id.
   * @return Completion after deletion.
   */
  async deleteBacktestRun(runId: string): Promise<void> {
    this.seedHistory();
    if (!this.history.delete(runId)) {
      throw apiError(404, 'NOT_FOUND', `unknown backtest run ${runId}`);
    }
  }

  /**
   * Lists DEMO activations, newest first.
   * @return Activations; nothing is evaluated or forwarded in DEMO.
   */
  async listActivations(): Promise<StrategyActivationList> {
    return {
      activations: [...this.activations.values()].sort(
        (a, b) => b.created_at_ms - a.created_at_ms
      ),
      runtime_enabled: false,
      forwarding_enabled: false,
    };
  }

  /**
   * Stores a DEMO activation with the market engine's rules.
   * @param request Activation request.
   * @return The ACTIVE activation.
   * @throws `ApiError` (409 `TRADE_MODE_DISABLED`) for AUTO_LIVE.
   */
  async createActivation(
    request: StrategyActivationInput
  ): Promise<StrategyActivation> {
    if (request.mode === 'AUTO_LIVE') {
      throw apiError(
        409,
        'TRADE_MODE_DISABLED',
        translate(AUTO_LIVE_REFUSAL, 'packages')
      );
    }
    const strategy = this.strategy(request.script_id);
    const now = this.now();
    this.sequence += 1;
    const activation: StrategyActivation = {
      ...request,
      mode: request.mode ?? 'ALERT_ONLY',
      channels: request.channels ?? ['UI'],
      inputs: request.inputs ?? {},
      history_bars: request.history_bars ?? 500,
      version: strategy.version,
      activation_id: `act-demo-${this.sequence}`,
      name: strategy.title,
      source_hash: 'demo',
      strategy_version_id: `${strategy.script_id}:v${strategy.version || 'demo'}`,
      state: 'ACTIVE',
      created_at_ms: now,
      updated_at_ms: now,
      last_checked_ms: null,
      last_error: null,
      emitted: 0,
      instruments: Object.fromEntries(
        request.instrument_ids.map(id => [
          id,
          {last_processed_ms: now, last_error: null},
        ])
      ),
    };
    this.activations.set(activation.activation_id, activation);
    return structuredClone(activation);
  }

  /**
   * Changes a DEMO activation's state.
   * @param activationId Activation id.
   * @param state New state.
   * @return Updated copy.
   * @throws `ApiError` (404 `NOT_FOUND`) for unknown ids.
   */
  private setState(
    activationId: string,
    state: StrategyActivation['state']
  ): StrategyActivation {
    const found = this.activations.get(activationId);
    if (!found) {
      throw apiError(404, 'NOT_FOUND', `activation ${activationId} not found`);
    }
    found.state = state;
    found.updated_at_ms = this.now();
    return structuredClone(found);
  }

  /**
   * Pauses a DEMO activation.
   * @param activationId Activation id.
   * @return The PAUSED activation.
   */
  async pauseActivation(activationId: string): Promise<StrategyActivation> {
    return this.setState(activationId, 'PAUSED');
  }

  /**
   * Resumes a DEMO activation.
   * @param activationId Activation id.
   * @return The ACTIVE activation.
   */
  async resumeActivation(activationId: string): Promise<StrategyActivation> {
    return this.setState(activationId, 'ACTIVE');
  }

  /**
   * Deletes a DEMO activation.
   * @param activationId Activation id.
   * @return Completion.
   */
  async deleteActivation(activationId: string): Promise<void> {
    this.activations.delete(activationId);
  }

  /**
   * Lists DEMO notification subscriptions. Only the in-app channel is
   * configured, so external channels are stored but never delivered.
   * @return Stored subscriptions and the configured channels (`UI` only).
   */
  async listAlertSubscriptions(): Promise<AlertSubscriptionList> {
    return {
      subscriptions: [...this.subscriptions.values()],
      configured_channels: ['UI'],
    };
  }

  /**
   * Stores a DEMO notification subscription.
   * @param subscription Subscription; replaces one with the same id.
   * @return Stored deep copy.
   * @throws `ApiError` (422 `VALIDATION_FAILED`) when the id is not 1-63
   *     lowercase letters, digits or dashes starting with a letter or digit.
   */
  async putAlertSubscription(
    subscription: AlertSubscription
  ): Promise<AlertSubscription> {
    if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(subscription.subscription_id)) {
      throw new ApiError(422, {
        code: 'VALIDATION_FAILED',
        message: 'Subscription id must be lowercase letters, digits or dashes.',
        trace_id: 'demo',
        retryable: false,
        field_errors: [],
      });
    }
    const stored = structuredClone(subscription);
    delete stored.web_push;
    this.subscriptions.set(stored.subscription_id, stored);
    return stored;
  }

  /**
   * Deletes an in-memory DEMO destination.
   * @param subscriptionId Public destination id.
   * @return Completion without external calls.
   */
  async deleteAlertSubscription(subscriptionId: string): Promise<void> {
    this.subscriptions.delete(subscriptionId);
  }

  /**
   * Explains that DEMO mode cannot deliver external test messages.
   * @param subscriptionId Destination id for the user-facing error.
   * @return Rejected promise; no simulated delivery is claimed.
   * @throws Error explaining that real engines must be connected.
   */
  async testAlertSubscription(subscriptionId: string): Promise<AlertDelivery> {
    throw new Error(
      `Connect the market engine to test ${subscriptionId}; DEMO mode does not send notifications.`
    );
  }

  /**
   * Rejects status queries because DEMO mode never sends notifications.
   * @param deliveryId Opaque identifier requested by the caller.
   * @return Rejected promise without a fabricated delivery.
   * @throws Error explaining that no external delivery exists.
   */
  async getAlertDelivery(deliveryId: string): Promise<AlertDelivery> {
    throw new Error(`No external delivery ${deliveryId} exists in DEMO mode.`);
  }

  /**
   * Lists signals, newest first.
   * @param query Strategy, kind and instrument filters, a bar-close window
   *     `[fromMs, toMs)` in epoch ms, and `limit` (default 100).
   * @return Matching signals by bar close, newest first, in one page (no
   *     cursor).
   */
  async listSignals(query: SignalQuery): Promise<SignalList> {
    const signals = this.signals
      .filter(
        s =>
          (!query.strategyId || s.strategy_id === query.strategyId) &&
          (!query.kinds || query.kinds.includes(s.kind)) &&
          (!query.instrumentId || s.instrument_id === query.instrumentId) &&
          (query.fromMs === undefined || s.bar_close_ms >= query.fromMs) &&
          (query.toMs === undefined || s.bar_close_ms < query.toMs)
      )
      .sort((a, b) => b.bar_close_ms - a.bar_close_ms)
      .slice(0, query.limit ?? 100);
    return {signals, next_cursor: null};
  }
}
