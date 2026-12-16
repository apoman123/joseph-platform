/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The single data-fetch seam of the backtest analytics
 * panel. The panel consumes an `AnalyticsSource`; the mock source serves
 * the golden-derived contract fixture, and `createEngineAnalyticsSource`
 * (the Phase Q6 wiring) serves real runs from the market engine: the
 * newest persisted run (or an explicit `runId`) is re-computed through
 * `POST /v1/backtests/compare`, which returns the full metrics contract
 * bundle per row. Every payload — fixture or HTTP — passes through
 * `parseAnalyticsBundle`, so a contract violation surfaces as an
 * `AnalyticsContractError` instead of a broken render.
 */

import {parseAnalyticsBundle, type AnalyticsBundle} from './contract';
import mockFixture from './fixtures/mock-bundle.json';

/** What the panel asks a source for; all fields are optional hints. */
export interface AnalyticsRequest {
  /** Stored run id, when the panel is bound to a history run. */
  runId?: string;
  /** Instrument symbol of the run. */
  symbol?: string;
  /** Benchmark symbol, or null when the run has none. */
  benchmark?: string | null;
}

/** One analytics bundle provider: mock fixture or the real engine API. */
export interface AnalyticsSource {
  /**
   * Loads the bundle for one request.
   * @param request What the panel asks for.
   * @return The validated bundle.
   */
  load(request: AnalyticsRequest): Promise<AnalyticsBundle>;
  /**
   * Exports a bundle as the self-contained HTML tearsheet. Optional: the
   * mock source omits it and the panel hides the export control.
   * @param bundle The bundle currently displayed.
   * @return The rendered tearsheet document.
   */
  exportTearsheet?(bundle: AnalyticsBundle): Promise<Blob>;
}

/** Raised when a payload does not match the frozen contract. */
export class AnalyticsContractError extends Error {
  /**
   * Creates the error.
   * @param message What failed to validate.
   */
  constructor(message: string) {
    super(message);
    this.name = 'AnalyticsContractError';
  }
}

/** Where the engine API lives and how to authenticate against it. */
export interface EngineAnalyticsConfig {
  /** Origin of the market engine API, no trailing slash. */
  baseUrl: string;
  /** Current bearer token; an empty string omits the header. */
  getToken: () => string;
}

/** The run parameters a compare re-computation needs. */
interface RunHint {
  scriptId: string;
  instrumentId: string;
  timeframe: string;
  limit: number;
}

/**
 * Creates the mock source: it serves the golden-derived contract fixture,
 * validated once per load. Demo mode and engine-less setups keep it.
 * @return The mock source.
 */
export function createMockAnalyticsSource(): AnalyticsSource {
  return {
    async load(): Promise<AnalyticsBundle> {
      const bundle = parseAnalyticsBundle(mockFixture);
      if (bundle === null) {
        throw new AnalyticsContractError(
          'The mock analytics fixture does not match the contract.'
        );
      }
      return bundle;
    },
  };
}

/**
 * Creates the Phase Q6 engine source. Persisted runs do not carry the
 * analytics bundle, so the source re-computes it: it reads the newest
 * run (or the explicitly requested `runId`) from the backtest history,
 * then posts that run's script/instrument/timeframe to
 * `POST /v1/backtests/compare`, whose ranked row carries the full
 * contract bundle computed by the native Rust analytics crate.
 * @param config Engine origin and token provider.
 * @return The engine-backed source.
 */
export function createEngineAnalyticsSource(
  config: EngineAnalyticsConfig
): AnalyticsSource {
  return {
    async load(request: AnalyticsRequest): Promise<AnalyticsBundle> {
      const run = await fetchRunHint(config, request.runId);
      return compareForRun(config, run);
    },
    async exportTearsheet(bundle: AnalyticsBundle): Promise<Blob> {
      const response = await fetch(
        `${config.baseUrl}/v1/backtests/tearsheet?mode=html`,
        {
          method: 'POST',
          headers: {
            ...authHeaders(config),
            'Content-Type': 'application/json',
          },
          body: JSON.stringify(bundle),
        }
      );
      if (!response.ok) {
        throw new Error(
          `The tearsheet endpoint answered with HTTP ${response.status}.`
        );
      }
      return response.blob();
    },
  };
}

/**
 * Builds the authorization headers for one engine call.
 * @param config Engine origin and token provider.
 * @return Headers carrying the bearer token when one exists.
 */
function authHeaders(config: EngineAnalyticsConfig): Record<string, string> {
  const token = config.getToken();
  return token === '' ? {} : {Authorization: `Bearer ${token}`};
}

/**
 * Resolves the run whose analytics the panel should show.
 * @param config Engine origin and token provider.
 * @param runId Explicit run id, or undefined for the newest run.
 * @return The compare parameters of that run.
 */
async function fetchRunHint(
  config: EngineAnalyticsConfig,
  runId: string | undefined
): Promise<RunHint> {
  const url =
    runId === undefined
      ? `${config.baseUrl}/v1/backtests`
      : `${config.baseUrl}/v1/backtests/${encodeURIComponent(runId)}`;
  const response = await fetch(url, {headers: authHeaders(config)});
  if (!response.ok) {
    throw new Error(
      `The backtest history endpoint answered with HTTP ${response.status}.`
    );
  }
  const payload: unknown = await response.json();
  const record = runId === undefined ? firstRun(payload) : payload;
  const hint = runHintOf(record);
  if (hint === null) {
    throw new Error(
      'No backtest runs yet — run a strategy backtest first, then reopen this panel.'
    );
  }
  return hint;
}

/**
 * Picks the newest run out of a list response.
 * @param payload The parsed `GET /v1/backtests` body.
 * @return The first run record, or undefined when the list is empty.
 */
function firstRun(payload: unknown): unknown {
  if (typeof payload !== 'object' || payload === null) return undefined;
  const runs = (payload as {runs?: unknown}).runs;
  if (!Array.isArray(runs) || runs.length === 0) return undefined;
  return runs[0];
}

/**
 * Extracts the compare parameters from one run record.
 * @param record The parsed run object (list item or single run).
 * @return The hint, or null when the record lacks the essentials.
 */
function runHintOf(record: unknown): RunHint | null {
  if (typeof record !== 'object' || record === null) return null;
  const run = record as {
    script_id?: unknown;
    instrument_id?: unknown;
    timeframe?: unknown;
    settings?: {limit?: unknown};
  };
  if (
    typeof run.script_id !== 'string' ||
    typeof run.instrument_id !== 'string' ||
    typeof run.timeframe !== 'string'
  ) {
    return null;
  }
  const limit =
    typeof run.settings?.limit === 'number' ? run.settings.limit : 500;
  return {
    scriptId: run.script_id,
    instrumentId: run.instrument_id,
    timeframe: run.timeframe,
    limit,
  };
}

/**
 * Re-computes the contract bundle for one run through the compare
 * endpoint and validates it against the frozen contract.
 * @param config Engine origin and token provider.
 * @param run The run's compare parameters.
 * @return The validated bundle.
 */
async function compareForRun(
  config: EngineAnalyticsConfig,
  run: RunHint
): Promise<AnalyticsBundle> {
  const response = await fetch(`${config.baseUrl}/v1/backtests/compare`, {
    method: 'POST',
    headers: {
      ...authHeaders(config),
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({
      script_ids: [run.scriptId],
      instrument_id: run.instrumentId,
      timeframe: run.timeframe,
      limit: run.limit,
    }),
  });
  if (!response.ok) {
    throw new Error(
      `The backtest compare endpoint answered with HTTP ${response.status}.`
    );
  }
  const payload: unknown = await response.json();
  const analytics = firstRowAnalytics(payload);
  if (analytics === undefined) {
    throw new AnalyticsContractError(
      'The compare endpoint returned no analytics for the latest run.'
    );
  }
  const bundle = parseAnalyticsBundle(analytics);
  if (bundle === null) {
    throw new AnalyticsContractError(
      'The compare endpoint returned a payload that does not match ' +
        'the frozen contract.'
    );
  }
  return bundle;
}

/**
 * Pulls the first ranked row's analytics out of a compare response.
 * @param payload The parsed compare body.
 * @return The raw analytics payload, or undefined when absent.
 */
function firstRowAnalytics(payload: unknown): unknown {
  if (typeof payload !== 'object' || payload === null) return undefined;
  const rows = (payload as {ranking?: unknown}).ranking;
  if (!Array.isArray(rows) || rows.length === 0) return undefined;
  const first = rows[0];
  if (typeof first !== 'object' || first === null) return undefined;
  return (first as {analytics?: unknown}).analytics;
}
