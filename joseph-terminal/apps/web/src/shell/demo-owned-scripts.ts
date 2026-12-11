/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO mode's owned-script store. DEMO has no Market
 * service, so Pine scripts the user writes or imports are kept in memory
 * for the session: saved as immutable versions with optimistic locking,
 * listed, read back, imported from `.pine` files (libraries first, an
 * unchanged file reported as such) and archived, as the service does. A
 * Pine script is checked by `editor/pine-check.ts` (loaded on first use),
 * which reads its declaration and inputs and reports the errors the editor
 * can tell; the full compiler, runs, scans and alerts need the Market
 * service. Python scripts need the service in every respect.
 */

import {
  ApiError,
  type AlertJob,
  type ErrorCode,
  type ErrorResponse,
  type ImportedScript,
  type PythonCatalog,
  type ScanJob,
  type ScriptDiagnostic,
  type ScriptImport,
  type ScriptImportResult,
  type ScriptInput,
  type ScriptResult,
  type ScriptValidation,
  type ScriptVersion,
} from '@joseph/contracts';
import type {OwnedScriptsClient} from './owned-scripts';
import {pineTarget} from './script-import';

/** Why DEMO refuses Python scripts. */
export const DEMO_PYTHON =
  'DEMO keeps Pine scripts only; connect the market engine to save, import or run Python scripts.';

/** Why DEMO refuses runs, scans and alert jobs. */
export const DEMO_RUN =
  'DEMO checks and saves Pine scripts but cannot run them; connect the market engine to run, scan or alert.';

/**
 * Builds a contract error.
 * @param status HTTP status.
 * @param code Error code.
 * @param message What went wrong.
 * @param diagnostics Problems at lines of the script, if any.
 * @return The error, as the HTTP client throws it.
 */
function failure(
  status: number,
  code: ErrorCode,
  message: string,
  diagnostics?: readonly ScriptDiagnostic[]
): ApiError {
  const body: ErrorResponse = {
    code,
    message,
    trace_id: 'demo',
    retryable: false,
    field_errors: [],
  };
  if (diagnostics) {
    // The contract caps the list at twenty problems.
    body.diagnostics = diagnostics.slice(0, 20) as ErrorResponse['diagnostics'];
  }
  return new ApiError(status, body);
}

/**
 * Returns a content hash of a version, as hex (FNV-1a over its JSON).
 * @param value Source and settings.
 * @return 16 hex digits.
 */
function contentHash(value: unknown): string {
  let high = 0x811c9dc5;
  let low = 0x01000193;
  for (const ch of JSON.stringify(value)) {
    const code = ch.codePointAt(0) ?? 0;
    high = Math.imul(high ^ code, 0x01000193) >>> 0;
    low = Math.imul(low ^ (code + high), 0x01000193) >>> 0;
  }
  return `${high.toString(16).padStart(8, '0')}${low.toString(16).padStart(8, '0')}`;
}

/** The parts of a script that make its content. */
type Content = Pick<
  ScriptVersion,
  'kind' | 'name' | 'source' | 'defaults' | 'libraries' | 'overlay'
>;

/**
 * Returns the hash of a version's content.
 * @param script Version or input.
 * @return Its hash.
 */
function hashOf(script: Content): string {
  return contentHash([
    script.kind,
    script.name,
    script.source,
    script.defaults ?? {},
    script.libraries ?? {},
    script.overlay ?? true,
  ]);
}

/** In-memory owned scripts of one DEMO session. */
export class DemoOwnedScripts implements OwnedScriptsClient {
  /** Versions by script id, oldest first. */
  private readonly scripts = new Map<string, ScriptVersion[]>();

  /**
   * Creates the store.
   * @param now Clock (UTC ms), injectable for tests.
   */
  constructor(private readonly now: () => number = Date.now) {}

  /**
   * Lists the latest version of every script.
   * @return The catalog; DEMO has no Python runtime.
   */
  async list(): Promise<PythonCatalog> {
    const scripts = [...this.scripts.values()].flatMap(versions => {
      const latest = versions.at(-1);
      return latest ? [latest] : [];
    });
    return {scripts, runtime_enabled: false, next_offset: null};
  }

  /**
   * Reads one version.
   * @param id Script id.
   * @param version Version number.
   * @return The version.
   * @throws ApiError NOT_FOUND when it does not exist.
   */
  async get(id: string, version: number): Promise<ScriptVersion> {
    const found = this.scripts.get(id)?.find(item => item.version === version);
    if (!found) {
      throw failure(404, 'NOT_FOUND', `script ${id} v${version} not found`);
    }
    return found;
  }

  /**
   * Checks a Pine script and reads its declaration and inputs.
   * @param body Script to check.
   * @return The validation, with the declaration and typed inputs.
   * @throws ApiError VALIDATION_FAILED with diagnostics for an invalid
   *     script; UNSUPPORTED for Python.
   */
  async validate(body: ScriptInput): Promise<ScriptValidation> {
    if (body.language !== 'pine') {
      throw failure(400, 'UNSUPPORTED', DEMO_PYTHON);
    }
    const {checkPine} = await import('./editor/pine-check');
    const report = checkPine(body.source, body.kind);
    const first = report.errors[0];
    if (first) {
      throw failure(422, 'VALIDATION_FAILED', first.message, report.errors);
    }
    return {
      valid: true,
      kind: body.kind,
      executed: false,
      language: 'pine',
      declaration: report.declaration,
      inputs: report.inputs,
    };
  }

  /**
   * Saves a Pine script as a new immutable version; the declaration names
   * it, sets its overlay and its inputs and their defaults.
   * @param body Script, with `expected_version` for a new version.
   * @return The saved version.
   * @throws ApiError CONFLICT for a stale or duplicate save, NOT_FOUND for
   *     a version of a missing script, VALIDATION_FAILED for an invalid one.
   */
  async save(body: ScriptInput): Promise<ScriptVersion> {
    const validation = await this.validate(body);
    const versions = this.scripts.get(body.script_id) ?? [];
    const latest = versions.at(-1);
    if (body.expected_version == null && latest) {
      throw failure(
        409,
        'CONFLICT',
        `script ${body.script_id} already exists; save a new version of it`
      );
    }
    if (body.expected_version != null && !latest) {
      throw failure(404, 'NOT_FOUND', `script ${body.script_id} not found`);
    }
    if (latest && body.expected_version !== latest.version) {
      throw failure(
        409,
        'CONFLICT',
        `script ${body.script_id} is at v${latest.version}; reload it before saving`
      );
    }
    if (latest && latest.kind !== body.kind) {
      throw failure(
        422,
        'VALIDATION_FAILED',
        `script ${body.script_id} is a ${latest.kind}; its role cannot change`
      );
    }
    const declaration = validation.declaration ?? null;
    const inputs = validation.inputs ?? {};
    const defaults = Object.fromEntries(
      Object.entries(inputs).map(([id, spec]) => [
        id,
        body.defaults?.[id] ?? spec?.default ?? null,
      ])
    );
    const content: Content = {
      kind: body.kind,
      name: declaration?.title || body.name,
      source: body.source,
      defaults,
      libraries: body.libraries ?? {},
      overlay: declaration?.overlay ?? body.overlay ?? true,
    };
    const version: ScriptVersion = {
      ...content,
      script_id: body.script_id,
      language: 'pine',
      inputs,
      short_title: declaration?.short_title ?? '',
      pine: declaration,
      version: (latest?.version ?? 0) + 1,
      source_hash: hashOf(content),
      created_at_ms: this.now(),
    };
    this.scripts.set(body.script_id, [...versions, version]);
    return version;
  }

  /**
   * Imports `.pine` files: libraries first, each as a new script or a new
   * version of the script with its id, unchanged files left alone.
   * @param body Selected files.
   * @return One outcome per file and the files that are not Pine.
   */
  async importScripts(body: ScriptImport): Promise<ScriptImportResult> {
    const skipped: Array<{path: string; reason: string}> = [];
    const targets = body.files.flatMap(file => {
      if (!file.path.endsWith('.pine')) {
        skipped.push({path: file.path, reason: DEMO_PYTHON});
        return [];
      }
      return [{file, target: pineTarget(file.path, file.source)}];
    });
    targets.sort(
      (a, b) =>
        Number(a.target.kind !== 'library') -
          Number(b.target.kind !== 'library') ||
        (a.file.path < b.file.path ? -1 : a.file.path > b.file.path ? 1 : 0)
    );
    const scripts: ImportedScript[] = [];
    for (const {file, target} of targets) {
      const stem = (file.path.split('/').at(-1) ?? file.path).replace(
        /\.pine$/,
        ''
      );
      const outcome: ImportedScript = {
        path: file.path,
        kind: target.kind,
        status: 'failed',
        name: stem,
        modules: 0,
        script_id: target.scriptId,
      };
      if (target.error !== null || target.scriptId === null) {
        scripts.push({...outcome, error: target.error});
        continue;
      }
      const latest = this.scripts.get(target.scriptId)?.at(-1);
      const draft: ScriptInput = {
        script_id: target.scriptId,
        kind: target.kind,
        name: stem,
        source: file.source,
        language: 'pine',
        ...(latest ? {expected_version: latest.version} : {}),
      };
      try {
        if (latest && latest.kind !== target.kind) {
          throw failure(
            422,
            'VALIDATION_FAILED',
            `your ${latest.kind} script ${latest.script_id} already uses this id`
          );
        }
        if (latest) {
          const validation = await this.validate(draft);
          const unchanged =
            latest.source === file.source &&
            latest.name === (validation.declaration?.title || stem);
          if (unchanged) {
            scripts.push({
              ...outcome,
              status: 'unchanged',
              name: latest.name,
              version: latest.version,
            });
            continue;
          }
        }
        const saved = await this.save(draft);
        scripts.push({
          ...outcome,
          status: latest ? 'updated' : 'created',
          name: saved.name,
          version: saved.version,
        });
      } catch (error) {
        scripts.push({
          ...outcome,
          error: error instanceof ApiError ? error.body.message : String(error),
        });
      }
    }
    return {scripts, skipped, files: body.files.length};
  }

  /**
   * Archives a script.
   * @param id Script id.
   * @throws ApiError NOT_FOUND when it does not exist.
   */
  async archive(id: string): Promise<void> {
    if (!this.scripts.delete(id)) {
      throw failure(404, 'NOT_FOUND', `script ${id} not found`);
    }
  }

  /**
   * Refuses to run a script.
   * @return Never resolves.
   * @throws ApiError UNSUPPORTED always.
   */
  async run(): Promise<ScriptResult> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }

  /**
   * Lists alert jobs; DEMO's owned scripts have none.
   * @return An empty list.
   */
  async alerts(): Promise<AlertJob[]> {
    return [];
  }

  /**
   * Refuses to save an alert job.
   * @return Never resolves.
   * @throws ApiError UNSUPPORTED always.
   */
  async saveAlert(): Promise<AlertJob> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }

  /**
   * Refuses to delete an alert job.
   * @throws ApiError UNSUPPORTED always.
   */
  async deleteAlert(): Promise<void> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }

  /**
   * Refuses to scan.
   * @return Never resolves.
   * @throws ApiError UNSUPPORTED always.
   */
  async scan(): Promise<ScanJob> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }

  /**
   * Refuses to read a scan.
   * @return Never resolves.
   * @throws ApiError UNSUPPORTED always.
   */
  async scanStatus(): Promise<ScanJob> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }

  /**
   * Refuses to cancel a scan.
   * @return Never resolves.
   * @throws ApiError UNSUPPORTED always.
   */
  async cancelScan(): Promise<ScanJob> {
    throw failure(400, 'UNSUPPORTED', DEMO_RUN);
  }
}
