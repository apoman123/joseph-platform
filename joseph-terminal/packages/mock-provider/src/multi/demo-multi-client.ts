/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO implementation of `MultiClient`: the seven preset
 * groups with synthetic memberships, a small seeded multi-run history and
 * launches that run as background jobs on the script-jobs pattern — the
 * launch answers pending, polling shows the run complete with one outcome
 * per instrument and a synthetic aggregate bundle. Cancelling a working
 * run marks it cancelled and its job stops at its next step. Nothing
 * survives the session; DEMO has no Python runtime and runs no strategy.
 */

import {
  ApiError,
  type ErrorCode,
  type InstrumentGroupList,
  type MultiClient,
  type MultiGroupExpansion,
  type MultiRun,
  type MultiRunItem,
  type MultiRunLaunch,
  type MultiRunList,
  type MultiRunRequest,
  type MultiWatchlistExpansion,
  type ResolvedGroup,
  type WatchlistsClient,
} from '@joseph/contracts';
import {DEMO_BUILTIN_STRATEGIES} from '../strategy/demo-strategy-catalog';
import {DEMO_SAMPLE_STRATEGY_ID} from '../strategy/demo-sample-strategy';
import {buildDemoMultiBundle} from './demo-multi-bundle';
import {DEMO_GROUP_DEFS, demoGroupMembers} from './demo-multi-groups';

/** Options of the DEMO multi client. */
export interface DemoMultiOptions {
  /** Clock in epoch ms (UTC; defaults to `Date.now`). */
  now?: () => number;
  /** Watchlists whose lists the run resolves watchlist ids through. */
  watchlists?: WatchlistsClient;
}

/** Per-launch values the aggregate bundle's echoed header needs. */
interface DemoRunParams {
  /** The script every instrument ran. */
  scriptId: string;
  /** Chart timeframe of the runs. */
  tf: string;
  /** Aggregate window start, epoch milliseconds. */
  fromMs: number;
  /** Aggregate window end, epoch milliseconds. */
  toMs: number;
  /** Currency the equity was pooled in. */
  accountCurrency: string;
}

/** One day in milliseconds; the seeded history spaces its runs by it. */
const DAY_MS = 86_400_000;

/** Multi-runs the DEMO client runs at once, mirroring the engine's cap. */
const MAX_RUNNING = 2;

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
 * Draws random hexadecimal digits.
 * @param bytes Bytes to draw.
 * @return Lowercase hexadecimal text.
 */
function randomHex(bytes: number): string {
  const buffer = new Uint8Array(bytes);
  globalThis.crypto.getRandomValues(buffer);
  return [...buffer].map(b => b.toString(16).padStart(2, '0')).join('');
}

/**
 * Deep-copies a JSON value.
 * @param value Value.
 * @return Copy.
 */
function copy<T>(value: T): T {
  // The value is plain JSON written by this module.
  return JSON.parse(JSON.stringify(value)) as T;
}

/**
 * DEMO multi-run service: the preset group catalogue, a seeded completed
 * history and launches that complete as background jobs with a synthetic
 * aggregate bundle. Nothing survives the session.
 */
export class DemoMultiClient implements MultiClient {
  private readonly now: () => number;
  private readonly watchlists: WatchlistsClient | null;
  private readonly runs = new Map<string, MultiRun>();
  private seeded = false;
  private deepLink = 1;

  /**
   * Creates the client.
   * @param options Clock and watchlist service.
   */
  constructor(options: DemoMultiOptions = {}) {
    this.now = options.now ?? Date.now;
    this.watchlists = options.watchlists ?? null;
  }

  /**
   * Seeds the history once: two completed multi-runs half a day apart, so
   * the history list and the report deep links have something to show in
   * DEMO. The bundles are synthetic (see `demo-multi-bundle`).
   */
  private seedRuns(): void {
    if (this.seeded) return;
    this.seeded = true;
    const seeds = [
      {
        runId: 'mrun_0000000000000001',
        scriptId: 'builtin:ema-trend-long',
        tf: '1h',
        createdMs: this.now() - DAY_MS,
        selection: {
          instrument_ids: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
          group_ids: [] as string[],
          group_top_n: null,
          watchlist_ids: [] as string[],
        },
      },
      {
        runId: 'mrun_0000000000000002',
        scriptId: 'builtin:rsi-reversion-short',
        tf: '4h',
        createdMs: this.now() - DAY_MS / 2,
        selection: {
          instrument_ids: [] as string[],
          group_ids: ['perps'],
          group_top_n: null,
          watchlist_ids: [] as string[],
        },
      },
    ];
    for (const seed of seeds) {
      const groupDefs = seed.selection.group_ids
        .map(groupId => DEMO_GROUP_DEFS.find(d => d.group_id === groupId))
        .filter((def): def is NonNullable<typeof def> => def !== undefined);
      const groupMembers = groupDefs.flatMap(def =>
        demoGroupMembers(def, seed.selection.group_top_n)
      );
      const selected = [
        ...seed.selection.instrument_ids,
        ...groupMembers,
      ].filter((id, index, all) => all.indexOf(id) === index);
      const resolution = {
        instrument_ids: [...seed.selection.instrument_ids],
        groups: groupDefs.map((def, index) => ({
          group_id: def.group_id,
          top_n: seed.selection.group_top_n,
          instrument_ids: demoGroupMembers(def, seed.selection.group_top_n),
          resolved_at_ms: seed.createdMs + index,
        })),
        watchlists: [] as MultiWatchlistExpansion[],
        selected,
      };
      this.runs.set(seed.runId, {
        run_id: seed.runId,
        script_id: seed.scriptId,
        version: 0,
        language: 'pine',
        timeframe: seed.tf,
        from_ms: seed.createdMs - 3 * DAY_MS,
        to_ms: seed.createdMs,
        status: 'complete',
        created_at_ms: seed.createdMs,
        updated_at_ms: seed.createdMs + 5_000,
        error: null,
        settings: {
          limit: 500,
          initial_equity: 10_000,
          commission_bps: 0,
          slippage_bps: 0,
          account_currency: 'USD',
          rf: 0,
        },
        inputs: {},
        selection: copy(seed.selection),
        resolution,
        periods_per_year: 365,
        outcomes: selected.map(instrumentId => ({
          instrument_id: instrumentId,
          run_id: `run_demo_multi_${this.deepLink++}`,
          result: null,
          error: null,
        })),
        aggregate:
          selected.length === 0
            ? null
            : buildDemoMultiBundle({
                instrumentIds: selected,
                scriptId: seed.scriptId,
                tf: seed.tf,
                fromMs: seed.createdMs - 3 * DAY_MS,
                toMs: seed.createdMs,
                accountCurrency: 'USD',
              }),
        warnings: [],
      });
    }
  }

  /**
   * Lists the group catalogue (`GET /v1/instrument-groups`).
   * @return The seven DEMO presets; the DEMO client holds no user groups.
   */
  async listInstrumentGroups(): Promise<InstrumentGroupList> {
    return {
      presets: DEMO_GROUP_DEFS.map(def => ({
        group_id: def.group_id,
        name: def.name,
        description: def.description,
        rule_kind: def.rule_kind,
      })),
      user_groups: [],
      as_of_ms: this.now(),
    };
  }

  /**
   * Resolves one preset (`GET /v1/instrument-groups/{group_id}/instruments`).
   * @param groupId Preset id.
   * @param topN Optional top-N membership cap.
   * @return The resolved members with their stamp and rule snapshot.
   * @throws ApiError 404 for an unknown group.
   */
  async resolveGroup(groupId: string, topN?: number): Promise<ResolvedGroup> {
    const def = DEMO_GROUP_DEFS.find(
      candidate => candidate.group_id === groupId
    );
    if (!def) {
      throw apiError(404, 'NOT_FOUND', `unknown group ${groupId}`);
    }
    return {
      group_id: groupId,
      members: demoGroupMembers(def, topN ?? null),
      resolved_at_ms: this.now(),
      rule: copy(def.rule),
    };
  }

  /**
   * Launches one script over the selection as a background job (`POST
   * /v1/backtests/multi`).
   * @param request Script, window, selection and simulation settings.
   * @return The pending multi-run to poll.
   * @throws ApiError 404 for an unknown script or group or watchlist, 422
   *     for an empty selection, 409 when the running cap is reached.
   */
  async launchMultiRun(request: MultiRunRequest): Promise<MultiRunLaunch> {
    this.seedRuns();
    const known =
      request.script_id === DEMO_SAMPLE_STRATEGY_ID ||
      DEMO_BUILTIN_STRATEGIES.some(
        script => script.script_id === request.script_id
      );
    if (!known) {
      throw apiError(404, 'NOT_FOUND', `unknown script ${request.script_id}`);
    }
    const instrumentIds = request.instrument_ids ?? [];
    const groupIds = request.group_ids ?? [];
    const watchlistIds = request.watchlist_ids ?? [];
    if (instrumentIds.length + groupIds.length + watchlistIds.length === 0) {
      throw apiError(
        422,
        'VALIDATION_FAILED',
        'a multi-run selects at least one instrument, group or watchlist'
      );
    }
    const active = [...this.runs.values()].filter(
      run => run.status === 'pending' || run.status === 'running'
    ).length;
    if (active >= MAX_RUNNING) {
      throw apiError(
        409,
        'CONFLICT',
        `${active} multi-runs are already running; wait or delete one`
      );
    }
    const groupTopN = request.group_top_n ?? null;
    const groups = this.expandGroups(groupIds, groupTopN);
    const watchlists = await this.expandWatchlists(watchlistIds);
    const groupMembers = groups.flatMap(expansion => expansion.instrument_ids);
    const watchlistMembers = watchlists.flatMap(
      expansion => expansion.instrument_ids
    );
    const selected = [
      ...instrumentIds,
      ...groupMembers,
      ...watchlistMembers,
    ].filter((id, index, all) => all.indexOf(id) === index);
    const createdAtMs = this.now();
    const accountCurrency = request.account_currency ?? 'USD';
    const run: MultiRun = {
      run_id: `mrun_${randomHex(8)}`,
      script_id: request.script_id,
      version: request.version ?? 0,
      language: 'pine',
      timeframe: request.tf,
      from_ms: request.from_ms ?? null,
      to_ms: request.to_ms ?? null,
      status: 'pending',
      created_at_ms: createdAtMs,
      updated_at_ms: createdAtMs,
      error: null,
      settings: {
        limit: request.limit ?? 500,
        initial_equity: request.initial_equity ?? 10_000,
        commission_bps: request.commission_bps ?? 0,
        slippage_bps: request.slippage_bps ?? 0,
        account_currency: request.account_currency ?? 'USD',
        rf: request.rf ?? 0,
      },
      inputs: request.inputs ?? {},
      selection: {
        instrument_ids: [...instrumentIds],
        group_ids: [...groupIds],
        group_top_n: groupTopN,
        watchlist_ids: [...watchlistIds],
      },
      resolution: {
        instrument_ids: [...instrumentIds],
        groups,
        watchlists,
        selected,
      },
      periods_per_year: null,
      outcomes: [],
      aggregate: null,
      warnings: [],
    };
    this.runs.set(run.run_id, run);
    const params: DemoRunParams = {
      scriptId: request.script_id,
      tf: request.tf,
      fromMs: run.from_ms ?? createdAtMs - 3 * DAY_MS,
      toMs: run.to_ms ?? createdAtMs,
      accountCurrency,
    };
    void this.evaluate(run, params).catch((err: unknown) => {
      run.status = 'failed';
      run.error = err instanceof Error ? err.message : String(err);
      run.updated_at_ms = this.now();
    });
    return {
      run_id: run.run_id,
      script_id: run.script_id,
      version: run.version,
      status: 'pending',
      created_at_ms: run.created_at_ms,
    };
  }

  /**
   * Tells whether a multi-run is still working.
   * @param run The stored run.
   * @return True while pending or running.
   */
  private isWorking(run: MultiRun): boolean {
    return run.status === 'pending' || run.status === 'running';
  }

  /**
   * Expands the requested group ids through the DEMO preset table.
   * @param groupIds Group ids in request order.
   * @param topN The membership cap handed to every group, or null.
   * @return One expansion per group, in request order.
   * @throws ApiError 404 for an unknown group.
   */
  private expandGroups(
    groupIds: readonly string[],
    topN: number | null
  ): MultiGroupExpansion[] {
    return groupIds.map(groupId => {
      const def = DEMO_GROUP_DEFS.find(
        candidate => candidate.group_id === groupId
      );
      if (!def) {
        throw apiError(404, 'NOT_FOUND', `unknown group ${groupId}`);
      }
      return {
        group_id: groupId,
        top_n: topN,
        instrument_ids: demoGroupMembers(def, topN),
        resolved_at_ms: this.now(),
      };
    });
  }

  /**
   * Expands the requested watchlist ids through the injected watchlists.
   * @param watchlistIds Watchlist ids in request order.
   * @return One expansion per list, in request order.
   * @throws ApiError 404 for an unknown list or no watchlist service.
   */
  private async expandWatchlists(
    watchlistIds: readonly string[]
  ): Promise<MultiWatchlistExpansion[]> {
    const expansions: MultiWatchlistExpansion[] = [];
    for (const watchlistId of watchlistIds) {
      if (!this.watchlists) {
        throw apiError(404, 'NOT_FOUND', `unknown watchlist ${watchlistId}`);
      }
      const {watchlists} = await this.watchlists.list();
      const list = watchlists.find(
        candidate => candidate.watchlist_id === watchlistId
      );
      if (!list) {
        throw apiError(404, 'NOT_FOUND', `unknown watchlist ${watchlistId}`);
      }
      expansions.push({
        watchlist_id: watchlistId,
        instrument_ids: list.sections.flatMap(
          section => section.instrument_ids
        ),
        resolved_at_ms: this.now(),
      });
    }
    return expansions;
  }

  /**
   * Runs a launched multi-run in the background: pending, running, then
   * complete with one outcome per selected instrument and the synthetic
   * aggregate bundle.
   * @param run The stored run.
   * @param params Values the bundle header echoes.
   * @return Completion.
   */
  private async evaluate(run: MultiRun, params: DemoRunParams): Promise<void> {
    await new Promise<void>(resolve => {
      setTimeout(resolve, 0);
    });
    if (!this.isWorking(run)) return;
    run.status = 'running';
    run.updated_at_ms = this.now();
    await new Promise<void>(resolve => {
      setTimeout(resolve, 0);
    });
    if (!this.isWorking(run)) return;
    const selected = run.resolution?.selected ?? [];
    run.outcomes = selected.map(instrumentId => ({
      instrument_id: instrumentId,
      run_id: `run_demo_multi_${this.deepLink++}`,
      result: null,
      error: null,
    }));
    if (selected.length > 0) {
      run.aggregate = buildDemoMultiBundle({
        instrumentIds: selected,
        scriptId: params.scriptId,
        tf: params.tf,
        fromMs: params.fromMs,
        toMs: params.toMs,
        accountCurrency: params.accountCurrency,
      });
      run.periods_per_year = 365;
    }
    run.status = 'complete';
    run.updated_at_ms = this.now();
  }

  /**
   * Reads one multi-run (`GET /v1/backtests/multi/{run_id}`).
   * @param runId Multi-run id.
   * @return The stored run.
   * @throws ApiError 404 for an unknown multi-run.
   */
  async multiRunStatus(runId: string): Promise<MultiRun> {
    this.seedRuns();
    return copy(this.run(runId));
  }

  /**
   * Cancels a multi-run, abandoning the instruments still working
   * (`POST /v1/backtests/multi/{run_id}/cancel`).
   * @param runId Multi-run id.
   * @return The cancelled or already finished run.
   * @throws ApiError 404 for an unknown multi-run.
   */
  async cancelMultiRun(runId: string): Promise<MultiRun> {
    this.seedRuns();
    const run = this.run(runId);
    if (this.isWorking(run)) {
      run.status = 'cancelled';
      run.updated_at_ms = this.now();
    }
    return copy(run);
  }

  /**
   * Lists the DEMO multi-runs, newest first (`GET /v1/backtests/multi`).
   * @return The history list.
   */
  async listMultiRuns(): Promise<MultiRunList> {
    this.seedRuns();
    return {
      runs: [...this.runs.values()]
        .sort(
          (a, b) =>
            b.created_at_ms - a.created_at_ms || (a.run_id < b.run_id ? 1 : -1)
        )
        .map(run => this.item(run)),
    };
  }

  /**
   * Deletes one multi-run (`DELETE /v1/backtests/multi/{run_id}`).
   * @param runId Multi-run id.
   * @return Completion after deletion.
   * @throws ApiError 404 for an unknown multi-run.
   */
  async deleteMultiRun(runId: string): Promise<void> {
    this.seedRuns();
    if (!this.runs.delete(runId)) {
      throw apiError(404, 'NOT_FOUND', `unknown multi backtest run ${runId}`);
    }
  }

  /**
   * Looks a stored run up.
   * @param runId Multi-run id.
   * @return The stored run.
   * @throws ApiError 404 for an unknown multi-run.
   */
  private run(runId: string): MultiRun {
    const run = this.runs.get(runId);
    if (!run) {
      throw apiError(404, 'NOT_FOUND', `unknown multi backtest run ${runId}`);
    }
    return run;
  }

  /**
   * Drops the full record of a run for a history list row.
   * @param run Stored run.
   * @return The list row with its outcome counts.
   */
  private item(run: MultiRun): MultiRunItem {
    return {
      run_id: run.run_id,
      script_id: run.script_id,
      version: run.version,
      language: run.language,
      timeframe: run.timeframe,
      from_ms: run.from_ms,
      to_ms: run.to_ms,
      status: run.status,
      instruments: run.resolution?.selected.length ?? 0,
      completed: run.outcomes.filter(outcome => outcome.error === null).length,
      failed: run.outcomes.filter(outcome => outcome.error !== null).length,
      created_at_ms: run.created_at_ms,
      updated_at_ms: run.updated_at_ms,
      error: run.error,
    };
  }
}
