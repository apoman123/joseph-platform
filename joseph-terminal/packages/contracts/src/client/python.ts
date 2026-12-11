/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Typed managed Python scripts, scans, alerts and heatmaps. */

import type {
  ScriptBatchEntry,
  ScriptBatchFrame,
  ScriptBatchResult,
  ScriptBatchRun,
  ScriptImport,
  ScriptImportResult,
  ScriptInput,
  ScriptValidation,
  ScriptVersion,
  ScriptRun,
  ScriptResult,
  ScanInput,
  ScanJob,
  AlertJobInput,
  AlertJob,
  HeatmapCatalog,
  HeatmapSnapshot,
  Signal,
  CatalogList,
  CatalogScript,
} from '../generated/contracts';
import {applyResultPatch} from './delta';
import {HttpTransport, type HttpClientOptions} from './http';
import type {
  PythonCatalog,
  ScriptsClient,
  StudyClient,
  StudyProgress,
} from './ports';

/** Heatmap request: family, optional data set and optional tile limit. */
export interface HeatmapQuery {
  /** Heatmap family. */
  type: 'stocks' | 'etfs' | 'crypto';
  /** Data set id of that family; the engine picks its default when absent. */
  dataset?: string;
  /** Maximum tiles; the data set's own size when absent. */
  limit?: number;
}

/** Most study results a client keeps to apply the engine's patches to. */
const HELD_RESULTS = 64;

/** Authenticated managed-code workflows; never sends broker credentials. */
export class PythonClient implements ScriptsClient, StudyClient {
  private readonly http: HttpTransport;
  /** Last result per study (run settings), oldest first, for patches. */
  private readonly held = new Map<
    string,
    {readonly etag: string; readonly result: ScriptResult}
  >();

  /**
   * Creates the client with the existing application's user credential.
   * @param options Fixed market URL, token provider and optional fetch adapter.
   */
  constructor(options: HttpClientOptions) {
    this.http = new HttpTransport(options);
  }

  /**
   * Lists the tenant's latest sources and runtime state.
   * @param offset Nonnegative source offset, default the first bounded page.
   * @return Owned source catalog; rejects on authentication or network errors.
   */
  list(offset = 0): Promise<PythonCatalog> {
    return this.http.request('GET', '/v1/scripts', {offset});
  }

  /**
   * Reads one immutable owned source version, including archived pins.
   * @param id Owned script slug.
   * @param version Exact immutable version.
   * @return Source version; rejects if it is unavailable to this tenant.
   */
  get(id: string, version: number): Promise<ScriptVersion> {
    return this.http.request(
      'GET',
      `/v1/scripts/${encodeURIComponent(id)}/versions/${version}`
    );
  }

  /**
   * Validates declarations and pinned imports without executing user code;
   * a Pine script is compiled.
   * @param body Source and configuration to check.
   * @return Validation result with a Pine script's declaration, typed
   *     inputs and warnings; rejects with an actionable source error whose
   *     body lists the diagnostics.
   */
  validate(body: ScriptInput): Promise<ScriptValidation> {
    return this.http.request('POST', '/v1/scripts/validate', undefined, body);
  }

  /**
   * Creates a source or appends a version using optimistic locking.
   * @param body New source with expected_version when editing.
   * @return Immutable saved version; rejects on stale edits or invalid source.
   */
  save(body: ScriptInput): Promise<ScriptVersion> {
    return this.http.request(
      'POST',
      body.expected_version
        ? `/v1/scripts/${encodeURIComponent(body.script_id)}/versions`
        : '/v1/scripts',
      undefined,
      body
    );
  }

  /**
   * Imports the script classes among selected files as owned scripts, with
   * the helper modules they import bundled into each saved version.
   * @param body Selected `.py` files by path relative to the chosen folder.
   * @return Outcome per script file and the files that could not be read;
   *     rejects when the isolated runtime is disabled or the body is invalid.
   */
  importScripts(body: ScriptImport): Promise<ScriptImportResult> {
    return this.http.request('POST', '/v1/scripts/import', undefined, body);
  }

  /**
   * Archives the visible head while retaining existing immutable imports.
   * @param id Owned script slug.
   * @return Resolves after archival; rejects on access or missing source.
   */
  archive(id: string): Promise<void> {
    return this.http.request('DELETE', `/v1/scripts/${encodeURIComponent(id)}`);
  }

  /**
   * Evaluates closed source bars without placing real orders or notifications.
   * @param id Owned runnable script slug.
   * @param body Immutable version, source range and input overrides.
   * @return Validated plots, drawings, simulated fills and source provenance.
   */
  run(id: string, body: ScriptRun): Promise<ScriptResult> {
    return this.http.request(
      'POST',
      `/v1/scripts/${encodeURIComponent(id)}/run`,
      undefined,
      body
    );
  }

  /**
   * Lists built-in and installed plugin scripts.
   * @param kind Optional role filter.
   * @return Catalog listing without source text.
   */
  catalog(kind?: CatalogScript['kind']): Promise<CatalogList> {
    return this.http.request('GET', '/v1/scripts/catalog', {kind});
  }

  /**
   * Starts a scan of the body's conditions combined with AND
   * (`POST /v1/script-scans`).
   * @param body Market selection, bounds and one to ten conditions.
   * @return Pending job for progress polling.
   */
  screen(body: ScanInput): Promise<ScanJob> {
    return this.http.request('POST', '/v1/script-scans', undefined, body);
  }

  /**
   * Lists custom alert signals (`GET /v1/signals?kind=CUSTOM_ALERT`).
   * @param limit Maximum rows, default two hundred.
   * @return Alert signals, newest first.
   */
  async alertLog(limit = 200): Promise<Signal[]> {
    const list = await this.http.request<{signals: Signal[]}>(
      'GET',
      '/v1/signals',
      {kind: 'CUSTOM_ALERT', limit}
    );
    return list.signals;
  }

  /**
   * Starts a bounded asynchronous market scan.
   * @param id Owned Filter script slug.
   * @param body Real market selection and explicit work limits.
   * @return Pending job for progress polling.
   */
  scan(id: string, body: ScanInput): Promise<ScanJob> {
    return this.http.request(
      'POST',
      `/v1/scripts/${encodeURIComponent(id)}/scan`,
      undefined,
      body
    );
  }

  /**
   * Reads persisted scan progress and actual matching symbols.
   * @param id Owned job identifier.
   * @return Current matches, errors and progress.
   */
  scanStatus(id: string): Promise<ScanJob> {
    return this.http.request(
      'GET',
      `/v1/script-scans/${encodeURIComponent(id)}`
    );
  }

  /**
   * Cancels a scan while keeping completed results.
   * @param id Owned job identifier.
   * @return Terminal job state.
   */
  cancelScan(id: string): Promise<ScanJob> {
    return this.http.request(
      'POST',
      `/v1/script-scans/${encodeURIComponent(id)}/cancel`
    );
  }

  /**
   * Lists pinned live conditions and their evaluation diagnostics.
   * @return Owned alert jobs, including disabled jobs.
   */
  alerts(): Promise<AlertJob[]> {
    return this.http.request('GET', '/v1/script-alerts');
  }

  /**
   * Creates or replaces a user-enabled future-bar condition.
   * @param body Pinned source, symbol and selected notification destinations.
   * @param id Optional owned job identifier for replacement.
   * @return Persistent condition state; rejects on invalid access or runtime.
   */
  saveAlert(body: AlertJobInput, id?: string): Promise<AlertJob> {
    return this.http.request(
      id ? 'PUT' : 'POST',
      `/v1/script-alerts${id ? `/${encodeURIComponent(id)}` : ''}`,
      undefined,
      body
    );
  }

  /**
   * Removes a condition without removing notification history.
   * @param id Owned condition identifier.
   * @return Resolves after removal.
   */
  deleteAlert(id: string): Promise<void> {
    return this.http.request(
      'DELETE',
      `/v1/script-alerts/${encodeURIComponent(id)}`
    );
  }

  /**
   * Loads one heatmap data set within the engine's short time budget.
   * @param query Heatmap family, optional data set id and tile limit.
   * @param signal Optional caller cancellation signal.
   * @return Tiles with available metrics, coverage and provenance.
   */
  heatmap(query: HeatmapQuery, signal?: AbortSignal): Promise<HeatmapSnapshot> {
    return this.http.request(
      'GET',
      '/v1/heatmap',
      {type: query.type, dataset: query.dataset, limit: query.limit},
      undefined,
      undefined,
      signal
    );
  }

  /**
   * Lists every heatmap data set with its availability.
   * @param signal Optional caller cancellation signal.
   * @return Data sets in menu order and the default per family.
   */
  heatmapCatalog(signal?: AbortSignal): Promise<HeatmapCatalog> {
    return this.http.request(
      'GET',
      '/v1/heatmap/catalog',
      undefined,
      undefined,
      undefined,
      signal
    );
  }

  /**
   * Reads one catalog script with its public source, when it has one.
   * @param scriptId Catalog id such as `builtin:ema`.
   * @return The script; protected plugin source is null.
   */
  catalogScript(scriptId: string): Promise<CatalogScript> {
    return this.http.request(
      'GET',
      `/v1/scripts/catalog/${encodeURIComponent(scriptId)}`
    );
  }

  /**
   * Runs several studies over one fetch of the same chart candles.
   *
   * The client remembers each study's last result and sends its etag, so
   * the engine may answer with a small patch; entries handed to callers
   * always carry the whole result.
   * @param body Shared candle range plus one entry per study.
   * @param onResult Optional callback delivered as each study completes.
   * @return One result or error per study, in request order.
   * @throws Error For duplicate, mismatched, missing or invalid stream
   *     entries. A patch that does not fit the held result becomes that
   *     study's error, and its next run returns the whole result.
   */
  async runBatch(
    body: ScriptBatchRun,
    onResult?: StudyProgress
  ): Promise<ScriptBatchResult> {
    const {runs, ...shared} = body;
    const keys = runs.map(run =>
      JSON.stringify([
        shared,
        run.script_id,
        run.version ?? null,
        run.inputs ?? {},
      ])
    );
    const bases = keys.map(key => this.held.get(key));
    // Mapping keeps the request's one-to-sixteen length.
    const sentRuns = runs.map((run, index) => {
      const base = bases[index];
      return base ? {...run, base_etag: base.etag} : run;
    }) as ScriptBatchRun['runs'];
    const sent: ScriptBatchRun = {...body, runs: sentRuns};
    const complete = (entry: ScriptBatchEntry, index: number) => {
      const key = keys[index] ?? '';
      let whole = entry;
      this.held.delete(key);
      if (entry.patch !== undefined && entry.patch !== null) {
        const base = bases[index];
        try {
          if (!base || !entry.etag) throw new Error('missing base');
          whole = {
            script_id: entry.script_id,
            result: applyResultPatch(base.result, entry.patch) as ScriptResult,
            etag: entry.etag,
          };
        } catch {
          // Nothing is held now, so the next refresh gets the whole result.
          return {
            script_id: entry.script_id,
            error: 'Study update did not fit the shown result; refreshing',
          };
        }
      }
      if (whole.result && whole.etag) {
        this.held.set(key, {etag: whole.etag, result: whole.result});
        while (this.held.size > HELD_RESULTS) {
          const oldest = this.held.keys().next().value;
          if (oldest === undefined) break;
          this.held.delete(oldest);
        }
      }
      return whole;
    };
    if (!onResult) {
      const answer = await this.http.request<ScriptBatchResult>(
        'POST',
        '/v1/scripts/run-batch',
        undefined,
        sent
      );
      return {results: answer.results.map(complete)};
    }
    const results: ScriptBatchResult['results'] = [];
    const received = new Set<number>();
    await this.http.stream<ScriptBatchFrame>(
      '/v1/scripts/run-batch/stream',
      sent,
      frame => {
        if (
          !Number.isInteger(frame.index) ||
          frame.index < 0 ||
          frame.index >= runs.length ||
          received.has(frame.index) ||
          !frame.entry ||
          frame.entry.script_id !== runs[frame.index]?.script_id
        ) {
          throw new Error('Invalid or duplicate study stream entry');
        }
        received.add(frame.index);
        const entry = complete(frame.entry, frame.index);
        results[frame.index] = entry;
        onResult(entry, frame.index);
      }
    );
    if (received.size !== runs.length) {
      throw new Error('Study stream ended before every result arrived');
    }
    return {results};
  }

  /**
   * Reads public built-in script source; protected plugin code is refused.
   * @param id Catalog id such as `builtin:ema`.
   * @return Read-only Python source and its availability label.
   * @throws `Error` when the script has no public source.
   */
  async source(id: string): Promise<{source: string; availability: string}> {
    const script = await this.catalogScript(id);
    if (typeof script.source !== 'string') {
      throw new Error('Source unavailable for this plugin');
    }
    return {source: script.source, availability: script.origin};
  }
}
