/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO `ScriptsClient`: screener scans and alert jobs over
 * the engine's built-in filters and alerts (mirrored in TypeScript) on the
 * synthetic DEMO instruments. Every result is DEMO data: snapshots carry
 * `feed_state: 'DEMO'` and alert signals `data_source: 'DEMO'`. Owned
 * Python scripts need a connected market engine; DEMO never runs Python.
 */

import type {
  AlertJob,
  AlertJobInput,
  Candle,
  CatalogList,
  CatalogScript,
  Instrument,
  JsonValue,
  MarketDataClient,
  MarketSnapshot,
  PythonCatalog,
  ScanConditionPin,
  ScanInput,
  ScanJob,
  ScriptsClient,
  ScriptVersion,
  Signal,
} from '@joseph/contracts';
import {demoInstrument} from '../market';
import {DEMO_INSTRUMENT_SPECS} from '../market/prices';
import {demoAlertEvents, hasDemoAlert} from './demo-alerts';
import {
  PriceWatch,
  priceSummary,
  renderMessage,
  sourceValue,
} from './demo-price-alerts';
import {
  DemoUnavailable,
  demoFilter,
  hasDemoFilter,
  type DemoBar,
} from './demo-filters';
import {DEMO_SCRIPT_CATALOG} from './demo-script-catalog';
import {studyEvents, studyProblem, studySummary} from './demo-study-alerts';
import builtinCatalog from '@joseph/contracts/builtin-scripts.json';
import {
  DEMO_STUDY_IDS,
  evaluateBuiltin,
  studyPeriods,
} from '../market/demo-scripts';

/** DEMO market reads a scan or alert job needs. */
export type DemoScriptsMarket = Pick<
  MarketDataClient,
  'getSnapshot' | 'getCandles' | 'getOrderBook'
>;

/** Options of the DEMO scripts client. */
export interface DemoScriptsOptions {
  /** DEMO market data source. */
  market: DemoScriptsMarket;
  /** Injectable clock (UTC ms). */
  now?: () => number;
  /**
   * Saved DEMO versions `list` returns (such as the DEMO Pine study of
   * the screener); none by default.
   */
  owned?: readonly ScriptVersion[];
}

/** Message for owned scripts, which only the engine can run. */
const ENGINE_ONLY =
  'DEMO runs only the built-in filters and alerts; connect the market engine to use your own Python scripts';

/**
 * Looks up a catalog script.
 * @param scriptId Catalog id.
 * @return Entry or undefined.
 */
function entryOf(scriptId: string): CatalogScript | undefined {
  return DEMO_SCRIPT_CATALOG.find(s => s.script_id === scriptId);
}

/**
 * Looks up a built-in indicator DEMO can run for a study alert: one with
 * no calendar periods or extra series.
 * @param scriptId Catalog id.
 * @return Entry or undefined.
 */
function indicatorOf(scriptId: string): CatalogScript | undefined {
  if (!DEMO_STUDY_IDS.includes(scriptId) || studyPeriods(scriptId).length) {
    return undefined;
  }
  const entry = (builtinCatalog as unknown as CatalogList).scripts.find(
    s => s.script_id === scriptId && s.kind === 'indicator'
  );
  return entry && Object.keys(entry.requests ?? {}).length === 0
    ? entry
    : undefined;
}

/**
 * Merges inputs over a catalog script's defaults, rejecting undeclared ones.
 * @param entry Catalog script.
 * @param inputs Overrides.
 * @return Effective inputs.
 * @throws `Error` for an undeclared input or a value outside its options.
 */
function effectiveInputs(
  entry: CatalogScript,
  inputs: Readonly<Record<string, unknown>> = {}
): Record<string, JsonValue> {
  const merged: Record<string, JsonValue> = {};
  for (const [name, spec] of Object.entries(entry.inputs)) {
    if (spec) merged[name] = spec.default;
  }
  for (const [name, value] of Object.entries(inputs)) {
    const spec = entry.inputs[name];
    if (!spec) throw new Error(`${entry.script_id} has no input ${name}`);
    if (spec.options && !spec.options.includes(value)) {
      throw new Error(`${name} must be one of ${spec.options.join(', ')}`);
    }
    merged[name] = value;
  }
  return merged;
}

/** In-memory DEMO scans and alert jobs; nothing leaves the browser. */
export class DemoScriptsClient implements ScriptsClient {
  private readonly market: DemoScriptsMarket;
  private readonly now: () => number;
  private readonly scans = new Map<string, ScanJob>();
  private readonly jobs = new Map<string, AlertJob>();
  private readonly log = new Map<string, Signal>();
  private sequence = 0;
  private fires = 0;

  /**
   * Creates the client.
   * @param options DEMO market source and clock.
   */
  constructor(private readonly options: DemoScriptsOptions) {
    this.market = options.market;
    this.now = options.now ?? (() => Date.now());
  }

  /**
   * Lists the DEMO mirror of the built-in filters and alerts.
   * @param kind Optional role filter.
   * @return Catalog listing.
   */
  async catalog(kind?: CatalogScript['kind']): Promise<CatalogList> {
    return {
      scripts: DEMO_SCRIPT_CATALOG.filter(s => !kind || s.kind === kind),
      failures: [],
    };
  }

  /**
   * Lists owned scripts: only the DEMO versions it was given.
   * @return Those versions, with the Python runtime disabled.
   */
  async list(): Promise<PythonCatalog> {
    return {
      scripts: [...(this.options.owned ?? [])],
      runtime_enabled: false,
      next_offset: null,
    };
  }

  /**
   * Runs a DEMO scan of built-in filters combined with AND.
   * @param body Market selection, bounds and conditions.
   * @return Running job; poll `scanStatus` for results.
   * @throws `Error` for owned scripts, non-filters or invalid inputs.
   */
  async screen(body: ScanInput): Promise<ScanJob> {
    const conditions = body.conditions ?? [];
    if (!conditions.length) throw new Error('add at least one filter');
    const pins: ScanConditionPin[] = conditions.map(condition => {
      const entry = entryOf(condition.script_id);
      if (!entry || !hasDemoFilter(entry.script_id)) {
        throw new Error(entry ? `${entry.title} is not a filter` : ENGINE_ONLY);
      }
      return {
        script_id: entry.script_id,
        version: 0,
        source_hash: entry.source_hash,
        title: entry.title,
        inputs: effectiveInputs(entry, condition.inputs),
      };
    });
    const [first] = pins;
    if (!first) throw new Error('add at least one filter');
    const job: ScanJob = {
      job_id: `demo-scan-${++this.sequence}`,
      script_id: first.script_id,
      version: 0,
      source_hash: first.source_hash,
      status: 'running',
      created_at_ms: this.now(),
      total: 0,
      scanned: 0,
      universe_count: 0,
      matches: [],
      errors: [],
      unavailable: [],
      error: null,
      conditions: pins,
    };
    this.scans.set(job.job_id, job);
    void this.run(job, body, pins);
    return {...job};
  }

  /**
   * Evaluates a DEMO scan, updating the stored job.
   * @param job Stored job.
   * @param body Scan request.
   * @param pins Resolved conditions.
   */
  private async run(
    job: ScanJob,
    body: ScanInput,
    pins: readonly ScanConditionPin[]
  ): Promise<void> {
    const now = this.now();
    const needle = (body.query ?? '').trim().toLowerCase();
    let rows: Instrument[] = DEMO_INSTRUMENT_SPECS.map(spec =>
      demoInstrument(spec, now)
    ).filter(
      row =>
        (!body.venue || body.venue === 'mock') &&
        (!body.market_type || row.key.market_type === body.market_type) &&
        (!needle ||
          `${row.instrument_id} ${row.name ?? ''} ${row.local_name ?? ''}`
            .toLowerCase()
            .includes(needle))
    );
    const snapshots = new Map<string, MarketSnapshot>();
    for (const row of rows) {
      try {
        snapshots.set(
          row.instrument_id,
          await this.market.getSnapshot(row.instrument_id)
        );
      } catch {
        // Reported as unavailable below.
      }
    }
    if (body.order_by === 'turnover') {
      const turnover = (row: Instrument) =>
        Number(snapshots.get(row.instrument_id)?.turnover_24h_quote ?? -1);
      rows = [...rows].sort((a, b) => turnover(b) - turnover(a));
    }
    job.universe_count = rows.length;
    rows = rows.slice(0, body.max_symbols ?? 100);
    job.total = rows.length;
    const matches: NonNullable<ScanJob['matches']> = [];
    const unavailable: NonNullable<ScanJob['unavailable']> = [];
    const errors: NonNullable<ScanJob['errors']> = [];
    job.matches = matches;
    job.unavailable = unavailable;
    job.errors = errors;
    const needsBook = pins.some(pin =>
      (entryOf(pin.script_id)?.metrics ?? []).includes('order_book')
    );
    for (const row of rows) {
      if (job.status !== 'running') return;
      const id = row.instrument_id;
      const snapshot = snapshots.get(id);
      if (!snapshot) {
        unavailable.push({instrument_id: id, error: 'quote unavailable'});
        job.scanned = (job.scanned ?? 0) + 1;
        continue;
      }
      let bars: DemoBar[] = [];
      if (body.history_bars) {
        const batch = await this.market.getCandles({
          instrumentId: id,
          timeframe: body.tf ?? '1d',
          limit: body.history_bars,
        });
        bars = batch.candles
          .filter(c => c.is_final)
          .map(c => ({
            open: Number(c.open),
            high: Number(c.high),
            low: Number(c.low),
            close: Number(c.close),
            volume: Number(c.base_volume),
          }));
      }
      const book = needsBook ? await this.market.getOrderBook(id, 100) : null;
      const context = {snapshot, instrument: row, bars, book, nowMs: now};
      const reasons: string[] = [];
      let state: 'match' | 'excluded' | 'unavailable' | 'error' = 'match';
      for (const pin of pins) {
        try {
          if (!demoFilter(pin.script_id, context, pin.inputs ?? {})) {
            state = 'excluded';
            break;
          }
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          if (!(err instanceof DemoUnavailable)) {
            errors.push({
              instrument_id: id,
              error: `${pin.title}: ${message}`,
            });
            state = 'error';
            break;
          }
          reasons.push(`${pin.title}: ${message}`);
          state = 'unavailable';
        }
      }
      if (state === 'match') {
        matches.push({
          instrument_id: id,
          snapshot: snapshot,
        });
      } else if (state === 'unavailable') {
        unavailable.push({instrument_id: id, error: reasons.join('; ')});
      }
      job.scanned = (job.scanned ?? 0) + 1;
    }
    if (job.status === 'running') job.status = 'complete';
  }

  /**
   * Reads a DEMO scan.
   * @param id Job id.
   * @return Current job state.
   * @throws `Error` when the job is unknown.
   */
  async scanStatus(id: string): Promise<ScanJob> {
    const job = this.scans.get(id);
    if (!job) throw new Error('scan job not found');
    return structuredClone(job);
  }

  /**
   * Cancels a DEMO scan, keeping partial results.
   * @param id Job id.
   * @return Job state.
   * @throws `Error` when the job is unknown.
   */
  async cancelScan(id: string): Promise<ScanJob> {
    const job = this.scans.get(id);
    if (!job) throw new Error('scan job not found');
    if (job.status === 'running' || job.status === 'pending') {
      job.status = 'cancelled';
    }
    return structuredClone(job);
  }

  /**
   * Lists DEMO alert jobs after evaluating newly closed bars.
   * @return Jobs in creation order.
   */
  async alerts(): Promise<AlertJob[]> {
    await this.evaluate();
    return [...this.jobs.values()].map(job => ({...job}));
  }

  /**
   * Creates or replaces a DEMO alert job on a built-in condition or a
   * quick price condition, with the engine's validation messages.
   * @param body Condition, symbol, frequency, expiry, message, inputs and
   *     destinations.
   * @param id Job to replace.
   * @return Saved job, active again; only bars closing after now are
   *     evaluated.
   * @throws `Error` for owned scripts, a condition without its fields, a
   *     past expiry, unknown jobs or invalid inputs.
   */
  async saveAlert(body: AlertJobInput, id?: string): Promise<AlertJob> {
    const now = this.now();
    const condition = body.condition ?? 'script';
    if (condition === 'price') {
      if (!body.price) throw new Error('a price alert needs a price condition');
      if (
        body.script_id != null ||
        body.version ||
        Object.keys(body.inputs ?? {}).length
      ) {
        throw new Error('a price alert takes no script, version or inputs');
      }
      if (body.study) throw new Error('a price alert takes no study condition');
    } else if (body.script_id == null || body.price != null) {
      throw new Error(
        'a script alert needs a script_id and no price condition'
      );
    }
    const problem = body.study ? studyProblem(body.study) : null;
    if (problem) throw new Error(problem);
    if (body.enabled && body.expires_ms != null && now >= body.expires_ms) {
      throw new Error('expires_ms must be in the future');
    }
    let sourceHash = 'demo-price-alert';
    let title = body.price ? priceSummary(body.price) : '';
    if (condition === 'script') {
      const entry =
        entryOf(body.script_id ?? '') ??
        (body.study ? indicatorOf(body.script_id ?? '') : undefined);
      const runnable =
        entry && (hasDemoAlert(entry.script_id) || entry.kind === 'indicator');
      if (!entry || !runnable || body.version !== 0) {
        throw new Error(
          entry ? `${entry.title} cannot publish alerts` : ENGINE_ONLY
        );
      }
      effectiveInputs(entry, body.inputs);
      sourceHash = entry.source_hash;
      title = body.study
        ? `${entry.title}: ${studySummary(body.study)}`
        : entry.title;
    }
    if (id && !this.jobs.has(id)) throw new Error('alert job not found');
    const job: AlertJob = {
      enabled: false,
      history_bars: 500,
      subscription_ids: [],
      version: 0,
      script_id: null,
      ...body,
      condition,
      price: body.price ? {source: 'close', ...body.price} : null,
      frequency: body.frequency ?? 'once_per_bar_close',
      expires_ms: body.expires_ms ?? null,
      message: body.message ?? '',
      inputs: {...(body.inputs ?? {})},
      job_id: id ?? `demo-alert-${++this.sequence}`,
      created_at_ms: (id && this.jobs.get(id)?.created_at_ms) || now,
      last_processed_ms: now,
      last_error: null,
      last_checked_ms: null,
      emitted: 0,
      source_hash: sourceHash,
      title,
      state: 'active',
      last_fired_ms: null,
      fired_bar_ms: null,
    };
    this.jobs.set(job.job_id, job);
    return {...job};
  }

  /**
   * Deletes a DEMO alert job; its log stays.
   * @param id Job id.
   */
  async deleteAlert(id: string): Promise<void> {
    this.jobs.delete(id);
  }

  /**
   * Lists the DEMO alert log after evaluating newly closed bars.
   * @param limit Maximum rows.
   * @return CUSTOM_ALERT signals, newest first.
   */
  async alertLog(limit = 200): Promise<Signal[]> {
    await this.evaluate();
    return [...this.log.values()]
      .sort((a, b) => b.bar_close_ms - a.bar_close_ms)
      .slice(0, limit);
  }

  /**
   * Fires a DEMO alert job now, as if its condition held on the latest
   * bar, so the in-app pop-up and sound can be tried.
   * @param id Job id.
   * @return The recorded signal.
   * @throws `Error` when the job is unknown or there are no bars.
   */
  async fireDemoAlert(id: string): Promise<Signal> {
    const job = this.jobs.get(id);
    if (!job) throw new Error('alert job not found');
    const now = this.now();
    const batch = await this.market.getCandles({
      instrumentId: job.instrument_id,
      timeframe: job.tf,
      limit: 2,
    });
    const candle = batch.candles.at(-1);
    if (!candle) throw new Error('No candles for this symbol');
    this.fires += 1;
    const name = `test-${this.fires}`;
    const symbol = job.instrument_id.split(':')[2] ?? job.instrument_id;
    this.record(job, candle, name, `DEMO: ${symbol}: ${job.title ?? ''}`, now);
    const signal = [...this.log.values()].find(
      s => s.condition === name && s.dedupe_key.includes(`|${job.job_id}|`)
    );
    if (!signal) throw new Error('the alert did not fire');
    return signal;
  }

  /**
   * Evaluates enabled, active jobs on bars closed since their checkpoint.
   * DEMO has no live stream, so every frequency is judged on closed bars:
   * only once stops (Triggered) after the first fire and a job past its
   * expiry becomes Expired.
   */
  private async evaluate(): Promise<void> {
    const now = this.now();
    for (const job of this.jobs.values()) {
      if (!job.enabled || (job.state ?? 'active') !== 'active') continue;
      if (job.expires_ms != null && now >= job.expires_ms) {
        job.state = 'expired';
        job.last_checked_ms = now;
        continue;
      }
      const entry =
        job.condition === 'price'
          ? undefined
          : (entryOf(job.script_id ?? '') ??
            (job.study ? indicatorOf(job.script_id ?? '') : undefined));
      if (job.condition !== 'price' && !entry) continue;
      job.last_checked_ms = now;
      try {
        const batch = await this.market.getCandles({
          instrumentId: job.instrument_id,
          timeframe: job.tf,
          limit: entry ? (job.history_bars ?? 500) : 50,
        });
        const candles = batch.candles.filter(
          c => c.is_final && c.end_ms <= now
        );
        const hits = entry
          ? scriptHits(entry, job, candles)
          : priceHits(job, candles);
        for (const hit of hits) {
          const candle = hit.candle;
          if (!candle || candle.end_ms <= job.last_processed_ms) continue;
          if (job.expires_ms != null && candle.end_ms > job.expires_ms) {
            continue;
          }
          this.record(job, candle, hit.name, hit.message, now);
          if (job.frequency === 'only_once') {
            job.state = 'triggered';
            break;
          }
        }
        job.last_processed_ms = Math.max(
          job.last_processed_ms,
          ...candles.map(c => c.end_ms)
        );
        job.last_error = null;
      } catch (err) {
        job.last_error = err instanceof Error ? err.message : String(err);
      }
    }
  }

  /**
   * Logs one fire of a job, once per job, condition and bar.
   * @param job Job that fired.
   * @param candle Bar the condition held on.
   * @param name Condition name.
   * @param message Script message, or the price summary.
   * @param now Evaluation time.
   */
  private record(
    job: AlertJob,
    candle: Candle,
    name: string,
    message: string,
    now: number
  ): void {
    const key = `demo|${job.job_id}|${job.source_hash ?? ''}|${name}|${candle.start_ms}`;
    if (this.log.has(key)) return;
    const strategyId =
      job.condition === 'price' ? 'price-alert' : (job.script_id ?? '');
    this.log.set(key, {
      signal_id: key,
      dedupe_key: key,
      tenant_id: 'demo-tenant',
      strategy_id: strategyId,
      strategy_version_id: `${strategyId}:v${job.condition === 'price' ? 1 : 0}`,
      source_hash: job.source_hash ?? '',
      instrument_id: job.instrument_id,
      direction: 'NONE',
      timeframe: job.tf,
      kind: 'CUSTOM_ALERT',
      severity: 'INFO',
      mode: 'ALERT_ONLY',
      bar_start_ms: candle.start_ms,
      bar_close_ms: candle.end_ms,
      evaluated_at_ms: now,
      data_source: 'DEMO',
      entry_price: null,
      stop_price: null,
      target_price: null,
      rr: null,
      condition: name,
      message: job.message
        ? renderMessage(job.message, job.instrument_id, job.tf, candle, now)
        : message,
    });
    job.emitted = (job.emitted ?? 0) + 1;
    job.last_fired_ms = now;
    job.fired_bar_ms = candle.start_ms;
  }
}

/**
 * Runs a script alert's condition (a built-in alert, or a built-in
 * indicator's study condition) on closed bars.
 * @param entry Catalog script.
 * @param job Alert job.
 * @param candles Closed bars, oldest first.
 * @return Bars where the condition holds.
 * @throws `Error` for invalid inputs or a missing plot.
 */
function scriptHits(
  entry: CatalogScript,
  job: AlertJob,
  candles: readonly Candle[]
): DemoHit[] {
  const inputs = effectiveInputs(entry, job.inputs);
  if (entry.kind === 'indicator') {
    const output = evaluateBuiltin(entry.script_id, {
      bars: candles.map(c => ({
        time_ms: c.start_ms,
        end_ms: c.end_ms,
        is_final: c.is_final,
        open: Number(c.open),
        high: Number(c.high),
        low: Number(c.low),
        close: Number(c.close),
        volume: Number(c.base_volume),
      })),
      inputs,
      timeframe: job.tf,
      instrumentId: job.instrument_id,
      extra: {},
      periods: {},
    });
    const byStart = new Map(candles.map(c => [c.start_ms, c]));
    const symbol = job.instrument_id.split(':')[2] ?? job.instrument_id;
    return studyEvents(job.study, output.plots, output.alerts).map(event => ({
      candle: byStart.get(event.time_ms),
      name: event.name,
      message: `DEMO: ${symbol}: ${event.message}`,
    }));
  }
  const events = demoAlertEvents(
    entry.script_id,
    candles.map(c => ({
      open: Number(c.open),
      high: Number(c.high),
      low: Number(c.low),
      close: Number(c.close),
      volume: Number(c.base_volume),
    })),
    inputs,
    job.instrument_id
  ).map(event => ({
    name: event.name,
    message: event.message,
    time_ms: candles[event.index]?.start_ms ?? -1,
    severity: 'INFO' as const,
  }));
  const byStart = new Map(candles.map(c => [c.start_ms, c]));
  return studyEvents(job.study, [], events).map(event => ({
    candle: byStart.get(event.time_ms),
    name: event.name,
    message: `DEMO: ${event.message}`,
  }));
}

/** A condition that held on one closed bar. */
interface DemoHit {
  /** The bar. */
  candle: Candle | undefined;
  /** Condition name. */
  name: string;
  /** Default message. */
  message: string;
}

/**
 * Judges a price alert on closed bars; earlier bars tell a crossing which
 * side the price came from.
 * @param job Price alert job.
 * @param candles Closed bars, oldest first.
 * @return Bars where the condition holds.
 */
function priceHits(job: AlertJob, candles: readonly Candle[]): DemoHit[] {
  const price = job.price;
  if (!price) return [];
  const watch = new PriceWatch();
  const level = Number(price.value);
  const symbol = job.instrument_id.split(':')[2] ?? job.instrument_id;
  return candles
    .filter(candle =>
      watch.observe(price.operator, sourceValue(price.source, candle), level)
    )
    .map(candle => ({
      candle,
      name: price.operator,
      message: `DEMO: ${symbol}: ${job.title ?? ''}`,
    }));
}
