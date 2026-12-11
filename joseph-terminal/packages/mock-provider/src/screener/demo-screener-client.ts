/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO `ScreenerClient`: the market engine's screens
 * (`/v1/screens`), preset lists, column outputs and saved setups, kept in
 * the browser. Universes are DEMO watchlists, the DEMO venue's presets or
 * the DEMO venue; fixed columns follow `demo-measure.ts` (the engine's
 * arithmetic); value columns run the DEMO built-in indicators and filters
 * and the DEMO Pine study. Every value is DEMO data.
 */

import type {
  Candle,
  CatalogScript,
  Instrument,
  JsonValue,
  MarketDataClient,
  ScreenColumnPin,
  ScreenInput,
  ScreenJob,
  ScreenPreset,
  ScreenPresetList,
  ScreenSourceOutputs,
  ScreenerClient,
  ScreenerSetup,
  ScreenerSetupInput,
  ScreenerSetupList,
  ScriptResult,
  StudyClient,
  Timeframe,
  WatchlistsClient,
} from '@joseph/contracts';
import {demoInstrument, DEMO_STUDY_IDS} from '../market';
import {DEMO_INSTRUMENT_SPECS} from '../market/prices';
import {DemoUnavailable, demoFilter, hasDemoFilter} from '../scripts';
import type {DemoWatchlistStorage} from '../watchlists';
import {
  FIXED_COLUMNS,
  alertSeries,
  fixedSeries,
  latest,
  passes,
  plotSeries,
  type Series,
} from './demo-measure';
import {
  DEMO_PINE_SCREENER_ID,
  DEMO_PINE_SCREENER_OUTPUTS,
  demoPineOutputs,
} from './demo-pine-screener';
import {
  MAX_SETUPS,
  checkScreen,
  checkSetup,
  screenerRefusal,
} from './demo-screener-rules';

/** Daily bars read for the fixed columns. */
const DAILY_BARS = 400;
/** Screens one client runs at once. */
const MAX_RUNNING = 4;
/** Reason of a listed instrument DEMO does not know. */
const UNKNOWN_INSTRUMENT = 'unknown instrument';
/** Refusal for scripts DEMO cannot run. */
const ENGINE_ONLY =
  'DEMO screens run the DEMO built-in indicators and filters and the DEMO Pine study; connect the market engine for other scripts';

/** The DEMO venue's preset lists. */
export const DEMO_SCREEN_PRESETS: readonly ScreenPreset[] = [
  {
    preset_id: 'demo-perpetuals',
    venue: 'mock',
    title: 'Demo perpetuals',
    instrument_ids: [
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
      'mock:perp:SOLUSD',
    ],
  },
  {
    preset_id: 'demo-all',
    venue: 'mock',
    title: 'Demo instruments',
    instrument_ids: [
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
      'mock:perp:SOLUSD',
      'mock:stock:ACME',
    ],
  },
];

/** Options of the DEMO screener client. */
export interface DemoScreenerOptions {
  /** DEMO market data. */
  market: Pick<MarketDataClient, 'getCandles' | 'getSnapshot'>;
  /** DEMO study runs and the built-in catalog. */
  studies: Pick<StudyClient, 'catalog' | 'runBatch'>;
  /** The user's DEMO watchlists (watchlist universes). */
  watchlists: Pick<WatchlistsClient, 'get'>;
  /** Where saved setups are kept; omitted keeps them in memory only. */
  storage?: DemoWatchlistStorage | null;
  /** Storage key (default `joseph.demo.screenerSetups`). */
  key?: string;
  /** Clock in UTC epoch milliseconds. */
  now?: () => number;
  /** Id generator (tests pin it); receives `job` or `setup`. */
  newId?: (kind: 'job' | 'setup') => string;
}

/** One instrument's outcome. */
interface Outcome {
  /** Instrument. */
  instrumentId: string;
  /** What happened. */
  state: 'row' | 'excluded' | 'unavailable' | 'error';
  /** The row's latest values. */
  values?: Record<string, number | null>;
  /** Reason of an unavailable or failed instrument. */
  message?: string;
}

/** A failure carrying whether it is missing data or an error. */
class ColumnFailure extends Error {
  /**
   * Creates the failure.
   * @param message Reason.
   * @param missing Whether data is missing (unavailable).
   */
  constructor(
    message: string,
    readonly missing: boolean
  ) {
    super(message);
  }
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
 * Converts a DEMO candle's numbers.
 * @param candle Candle.
 * @return Close and volume as numbers.
 */
function numbers(candle: Candle): {close: number; volume: number} {
  return {close: Number(candle.close), volume: Number(candle.base_volume)};
}

/**
 * Returns a setup's view with the engine's defaults filled in.
 * @param input Setup input.
 * @return Complete view.
 */
function viewOf(input: ScreenerSetupInput): ScreenerSetup['view'] {
  return {
    sort_column: null,
    sort_descending: true,
    hidden: [],
    mode: 'standard',
    ...copy(input.view ?? {}),
  };
}

/** In-memory DEMO screens and saved setups. */
export class DemoScreenerClient implements ScreenerClient {
  private readonly jobs = new Map<string, ScreenJob>();
  private readonly running = new Set<string>();
  private readonly key: string;
  private readonly now: () => number;
  private setups: ScreenerSetup[];

  /**
   * Creates the client, loading saved setups from the storage.
   * @param options DEMO sources, storage, clock and ids.
   */
  constructor(private readonly options: DemoScreenerOptions) {
    this.key = options.key ?? 'joseph.demo.screenerSetups';
    this.now = options.now ?? (() => Date.now());
    this.setups = this.load();
  }

  /**
   * Draws an id.
   * @param kind Job or setup.
   * @return Job id (32 hex digits) or setup id (`ss_` and 16).
   */
  private id(kind: 'job' | 'setup'): string {
    if (this.options.newId) return this.options.newId(kind);
    return kind === 'job' ? randomHex(16) : `ss_${randomHex(8)}`;
  }

  /**
   * Reads saved setups defensively.
   * @return Setups; empty when nothing (well-formed) is stored.
   */
  private load(): ScreenerSetup[] {
    try {
      const text = this.options.storage?.getItem(this.key);
      if (!text) return [];
      const parsed: unknown = JSON.parse(text);
      // Written by `save` below; malformed values are dropped.
      return Array.isArray(parsed)
        ? (parsed as ScreenerSetup[]).filter(
            row => typeof row?.setup_id === 'string' && !!row.screen
          )
        : [];
    } catch {
      return [];
    }
  }

  /** Saves the setups; a full or blocked storage keeps them in memory. */
  private save(): void {
    try {
      this.options.storage?.setItem(this.key, JSON.stringify(this.setups));
    } catch {
      // In memory only.
    }
  }

  /**
   * Lists the DEMO venue's presets.
   * @return Presets.
   */
  async presets(): Promise<ScreenPresetList> {
    return {presets: copy([...DEMO_SCREEN_PRESETS])};
  }

  /**
   * Finds a built-in catalog script.
   * @param scriptId Catalog id.
   * @return Entry or undefined.
   */
  private async catalogEntry(
    scriptId: string
  ): Promise<CatalogScript | undefined> {
    const catalog = await this.options.studies.catalog();
    return catalog.scripts.find(s => s.script_id === scriptId);
  }

  /**
   * Describes what a script offers a value column.
   * @param scriptId Catalog id or the DEMO Pine study.
   * @return Inputs, plots and conditions.
   * @throws ApiError 404 for scripts DEMO does not know.
   */
  async outputs(scriptId: string): Promise<ScreenSourceOutputs> {
    if (scriptId === DEMO_PINE_SCREENER_ID) {
      return copy(DEMO_PINE_SCREENER_OUTPUTS);
    }
    const entry = await this.catalogEntry(scriptId);
    if (!entry) {
      throw screenerRefusal(404, 'NOT_FOUND', `unknown script ${scriptId}`);
    }
    if (entry.kind === 'library') {
      throw screenerRefusal(
        422,
        'VALIDATION_FAILED',
        `${scriptId} is a library; pick an indicator, filter, alert or strategy`
      );
    }
    return {
      script_id: entry.script_id,
      version: 0,
      title: entry.title,
      kind: entry.kind,
      language: 'python',
      inputs: copy(entry.inputs) as ScreenSourceOutputs['inputs'],
      defaults: Object.fromEntries(
        Object.entries(entry.inputs).map(([name, spec]) => [
          name,
          spec?.default ?? null,
        ])
      ),
      plots: [],
      screener_plots: [],
      alertconditions: [],
    };
  }

  /**
   * Resolves and checks one value column.
   * @param column Column.
   * @param index Position.
   * @return The pin.
   * @throws ApiError for scripts DEMO cannot run or undeclared inputs.
   */
  private async pin(
    column: NonNullable<ScreenInput['columns']>[number],
    index: number
  ): Promise<ScreenColumnPin> {
    const tf = column.tf ?? '1d';
    const overrides = column.inputs ?? {};
    if (column.script_id === DEMO_PINE_SCREENER_ID) {
      const outputs = DEMO_PINE_SCREENER_OUTPUTS;
      return {
        column_id: column.column_id,
        script_id: outputs.script_id,
        version: 1,
        source_hash: 'demo',
        title: column.title || outputs.title,
        kind: 'indicator',
        language: 'pine',
        tf,
        plot: column.plot ?? null,
        alertcondition: column.alertcondition ?? null,
        inputs: {...outputs.defaults, ...overrides},
        plots: [],
      };
    }
    const entry = await this.catalogEntry(column.script_id);
    if (!entry) {
      throw screenerRefusal(
        404,
        'NOT_FOUND',
        `unknown script ${column.script_id}`
      );
    }
    const runnable =
      (entry.kind === 'indicator' &&
        DEMO_STUDY_IDS.includes(entry.script_id)) ||
      (entry.kind === 'filter' && hasDemoFilter(entry.script_id));
    if (!runnable) throw screenerRefusal(422, 'VALIDATION_FAILED', ENGINE_ONLY);
    const inputs: Record<string, JsonValue> = {};
    for (const [name, spec] of Object.entries(entry.inputs)) {
      if (spec) inputs[name] = spec.default;
    }
    for (const [name, value] of Object.entries(overrides)) {
      if (!entry.inputs[name]) {
        throw screenerRefusal(
          422,
          'VALIDATION_FAILED',
          `${entry.script_id} has no input ${name}`
        );
      }
      inputs[name] = value ?? null;
    }
    if (
      entry.kind === 'filter' &&
      (column.plot != null || column.alertcondition != null)
    ) {
      throw screenerRefusal(
        422,
        'VALIDATION_FAILED',
        `columns[${index}] reads a Filter script, whose value is its decision`
      );
    }
    return {
      column_id: column.column_id,
      script_id: entry.script_id,
      version: 0,
      source_hash: entry.source_hash,
      title: column.title || entry.title,
      kind: entry.kind,
      language: 'python',
      tf,
      plot: column.plot ?? null,
      alertcondition: column.alertcondition ?? null,
      inputs,
      plots: [],
    };
  }

  /**
   * Checks that a universe exists.
   * @param input The screen.
   * @throws ApiError 404 for an unknown watchlist, preset or venue.
   */
  private async checkUniverse(input: ScreenInput): Promise<void> {
    const universe = input.universe;
    if (universe.kind === 'watchlist') {
      await this.options.watchlists.get(String(universe.watchlist_id));
    } else if (universe.kind === 'preset') {
      if (!DEMO_SCREEN_PRESETS.some(p => p.preset_id === universe.preset_id)) {
        throw screenerRefusal(
          404,
          'NOT_FOUND',
          `unknown preset ${universe.preset_id}`
        );
      }
    } else if (universe.venue !== 'mock') {
      throw screenerRefusal(
        404,
        'NOT_FOUND',
        `venue ${String(universe.venue)} is not enabled`
      );
    }
  }

  /**
   * Starts a DEMO screen.
   * @param input The screen.
   * @return The pending job.
   * @throws ApiError like the engine for a broken rule, an unknown
   *     universe, a script DEMO cannot run or four running screens.
   */
  async run(input: ScreenInput): Promise<ScreenJob> {
    checkScreen(input);
    const pins: ScreenColumnPin[] = [];
    for (const [index, column] of (input.columns ?? []).entries()) {
      pins.push(await this.pin(column, index));
    }
    await this.checkUniverse(input);
    if (this.running.size >= MAX_RUNNING) {
      throw screenerRefusal(
        409,
        'CONFLICT',
        'four screens are already running; wait or cancel one'
      );
    }
    const job: ScreenJob = {
      job_id: this.id('job'),
      status: 'pending',
      created_at_ms: this.now(),
      request: copy(input),
      columns: pins,
      total: 0,
      scanned: 0,
      universe_count: 0,
      excluded: 0,
      rows: [],
      unavailable: [],
      errors: [],
      error: null,
    };
    this.jobs.set(job.job_id, job);
    this.start(job, null);
    return copy(job);
  }

  /**
   * Runs a job in the background.
   * @param job Stored job.
   * @param retried Ids to evaluate again, or null for the universe.
   */
  private start(job: ScreenJob, retried: string[] | null): void {
    this.running.add(job.job_id);
    void this.evaluate(job, retried)
      .catch((err: unknown) => {
        if (job.status === 'pending' || job.status === 'running') {
          job.status = 'failed';
          job.error = (err instanceof Error ? err.message : String(err)).slice(
            0,
            400
          );
        }
      })
      .finally(() => void this.running.delete(job.job_id));
  }

  /**
   * Reads a screen.
   * @param jobId Job id.
   * @return The job.
   * @throws ApiError 404 for an unknown screen.
   */
  async status(jobId: string): Promise<ScreenJob> {
    return copy(this.job(jobId));
  }

  /**
   * Looks a stored job up.
   * @param jobId Job id.
   * @return The stored job.
   * @throws ApiError 404 when unknown.
   */
  private job(jobId: string): ScreenJob {
    const job = this.jobs.get(jobId);
    if (!job) {
      throw screenerRefusal(404, 'NOT_FOUND', `unknown screen ${jobId}`);
    }
    return job;
  }

  /**
   * Cancels a screen.
   * @param jobId Job id.
   * @return The cancelled or finished job.
   */
  async cancel(jobId: string): Promise<ScreenJob> {
    const job = this.job(jobId);
    if (job.status === 'pending' || job.status === 'running') {
      job.status = 'cancelled';
    }
    return copy(job);
  }

  /**
   * Evaluates a finished screen's failed instruments again.
   * @param jobId Job id.
   * @return The running or unchanged job.
   * @throws ApiError 409 while it runs or when four screens run.
   */
  async retry(jobId: string): Promise<ScreenJob> {
    const job = this.job(jobId);
    if (job.status === 'pending' || job.status === 'running') {
      throw screenerRefusal(
        409,
        'CONFLICT',
        `screen ${jobId} is still running`
      );
    }
    const failed = [...(job.unavailable ?? []), ...(job.errors ?? [])].map(
      row => row.instrument_id
    );
    if (!failed.length) return copy(job);
    if (this.running.size >= MAX_RUNNING) {
      throw screenerRefusal(
        409,
        'CONFLICT',
        'four screens are already running; wait or cancel one'
      );
    }
    job.unavailable = [];
    job.errors = [];
    job.scanned = (job.scanned ?? 0) - failed.length;
    job.status = 'running';
    job.error = null;
    this.start(job, failed);
    return copy(job);
  }

  /**
   * Selects a screen's instrument ids.
   * @param input The screen.
   * @return Ids in evaluation order and the universe's size.
   */
  private async universe(input: ScreenInput): Promise<[string[], number]> {
    const universe = input.universe;
    const max = input.max_symbols ?? 500;
    if (universe.kind === 'venue') {
      const now = this.now();
      const needle = (universe.query ?? '').trim().toLowerCase();
      let rows: Instrument[] = DEMO_INSTRUMENT_SPECS.map(spec =>
        demoInstrument(spec, now)
      )
        .filter(
          row =>
            (!universe.market_type ||
              row.key.market_type === universe.market_type) &&
            (!needle ||
              `${row.instrument_id} ${row.name ?? ''} ${row.local_name ?? ''}`
                .toLowerCase()
                .includes(needle))
        )
        .sort((a, b) => (a.instrument_id < b.instrument_id ? -1 : 1));
      if (input.order_by === 'turnover') {
        const turnover = new Map<string, number>();
        for (const row of rows) {
          const snapshot = await this.options.market
            .getSnapshot(row.instrument_id)
            .catch(() => null);
          turnover.set(
            row.instrument_id,
            Number(snapshot?.turnover_24h_quote ?? -1)
          );
        }
        rows = [...rows].sort(
          (a, b) =>
            (turnover.get(b.instrument_id) ?? -1) -
            (turnover.get(a.instrument_id) ?? -1)
        );
      }
      return [rows.slice(0, max).map(row => row.instrument_id), rows.length];
    }
    let listed: string[];
    if (universe.kind === 'watchlist') {
      const list = await this.options.watchlists.get(
        String(universe.watchlist_id)
      );
      listed = list.sections.flatMap(section => section.instrument_ids);
    } else {
      listed = [
        ...(DEMO_SCREEN_PRESETS.find(p => p.preset_id === universe.preset_id)
          ?.instrument_ids ?? []),
      ];
    }
    return [listed.slice(0, max), listed.length];
  }

  /**
   * Evaluates instruments one by one, updating the stored job.
   * @param job Stored job.
   * @param retried Ids to evaluate again, or null for the universe.
   */
  private async evaluate(
    job: ScreenJob,
    retried: string[] | null
  ): Promise<void> {
    let ids: string[];
    if (retried === null) {
      const [selected, count] = await this.universe(job.request);
      if (job.status !== 'pending') return;
      ids = selected;
      job.universe_count = count;
      job.total = ids.length;
      job.status = 'running';
    } else ids = retried;
    for (const id of ids) {
      if (job.status !== 'running') return;
      const outcome = await this.measure(job, id);
      if (job.status !== 'running') return;
      if (outcome.state === 'row') {
        (job.rows ??= []).push({
          instrument_id: id,
          values: outcome.values ?? {},
        });
      } else if (outcome.state === 'excluded') {
        job.excluded = (job.excluded ?? 0) + 1;
      } else {
        const failure = {instrument_id: id, error: outcome.message ?? ''};
        if (outcome.state === 'unavailable') {
          (job.unavailable ??= []).push(failure);
        } else (job.errors ??= []).push(failure);
      }
      job.scanned = (job.scanned ?? 0) + 1;
    }
    if (job.status === 'running') job.status = 'complete';
  }

  /**
   * Measures one instrument and applies the filters.
   * @param job The job.
   * @param instrumentId Instrument id.
   * @return The outcome.
   */
  private async measure(
    job: ScreenJob,
    instrumentId: string
  ): Promise<Outcome> {
    if (
      !DEMO_INSTRUMENT_SPECS.some(spec => spec.instrumentId === instrumentId)
    ) {
      return {instrumentId, state: 'unavailable', message: UNKNOWN_INSTRUMENT};
    }
    let series: Map<string, Series>;
    try {
      series = await this.columns(job, instrumentId);
    } catch (err) {
      const message = (err instanceof Error ? err.message : String(err)).slice(
        0,
        400
      );
      const missing = err instanceof ColumnFailure && err.missing;
      return {
        instrumentId,
        state: missing ? 'unavailable' : 'error',
        message,
      };
    }
    const values: Record<string, number | null> = {};
    for (const column of [
      ...FIXED_COLUMNS,
      ...(job.columns ?? []).map(pin => pin.column_id),
    ]) {
      const found = series.get(column);
      values[column] = found ? latest(found) : null;
    }
    for (const rule of job.request.filters ?? []) {
      const against = rule.against ?? null;
      if (
        !passes(
          rule,
          series.get(rule.column) ?? null,
          against === null ? null : (series.get(against) ?? null)
        )
      ) {
        return {instrumentId, state: 'excluded'};
      }
    }
    return {instrumentId, state: 'row', values};
  }

  /**
   * Measures every column of one instrument.
   * @param job The job.
   * @param instrumentId Instrument id.
   * @return Series by column id.
   * @throws ColumnFailure When data is missing or a column fails.
   */
  private async columns(
    job: ScreenJob,
    instrumentId: string
  ): Promise<Map<string, Series>> {
    const market = this.options.market;
    const daily = await market.getCandles({
      instrumentId,
      timeframe: '1d',
      limit: DAILY_BARS,
    });
    if (!daily.candles.length) throw new ColumnFailure('no daily bars', true);
    const series = new Map<string, Series>(
      Object.entries(
        fixedSeries(
          daily.candles.map(candle => ({
            time_ms: candle.start_ms,
            is_final: candle.is_final,
            ...numbers(candle),
          }))
        )
      )
    );
    const candles = new Map<string, Candle[]>();
    for (const pin of job.columns ?? []) {
      try {
        let bars = candles.get(pin.tf);
        if (!bars) {
          bars = (
            await market.getCandles({
              instrumentId,
              timeframe: pin.tf as Timeframe,
              limit: job.request.history_bars ?? 300,
            })
          ).candles;
          candles.set(pin.tf, bars);
        }
        if (!bars.length) throw new ColumnFailure('no bars', true);
        series.set(pin.column_id, await this.column(pin, instrumentId, bars));
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        throw new ColumnFailure(
          `${pin.title}: ${message}`,
          (err instanceof ColumnFailure && err.missing) ||
            err instanceof DemoUnavailable
        );
      }
    }
    return series;
  }

  /**
   * Runs one column's script on an instrument's bars.
   * @param pin The column.
   * @param instrumentId Instrument id.
   * @param bars Bars of its timeframe, the last possibly forming.
   * @return The column's series.
   */
  private async column(
    pin: ScreenColumnPin,
    instrumentId: string,
    bars: readonly Candle[]
  ): Promise<Series> {
    const inputs = pin.inputs ?? {};
    if (pin.kind === 'filter') {
      const snapshot = await this.options.market.getSnapshot(instrumentId);
      const spec = DEMO_INSTRUMENT_SPECS.find(
        row => row.instrumentId === instrumentId
      );
      if (!spec) throw new ColumnFailure(UNKNOWN_INSTRUMENT, true);
      const closed = bars
        .filter(bar => bar.is_final)
        .map(bar => ({
          open: Number(bar.open),
          high: Number(bar.high),
          low: Number(bar.low),
          close: Number(bar.close),
          volume: Number(bar.base_volume),
        }));
      const matched = demoFilter(
        pin.script_id,
        {
          snapshot,
          instrument: demoInstrument(spec, this.now()),
          bars: closed,
          book: null,
          nowMs: this.now(),
        },
        inputs
      );
      return {values: [matched ? 1 : 0], forming: false};
    }
    const forming = bars.length > 0 && !bars[bars.length - 1]?.is_final;
    const starts = bars.map(bar => bar.start_ms);
    const pine = pin.script_id === DEMO_PINE_SCREENER_ID;
    const result = await this.study(
      instrumentId,
      pin,
      pine ? 'builtin:rsi' : pin.script_id,
      pine ? {length: inputs.length ?? 14, source: 'close'} : inputs,
      bars.length
    );
    let plots: Array<{name: string; values: Array<number | null>}>;
    let fired: Set<number>;
    if (pine) {
      const rsi = result.plots.find(plot => plot.name === 'RSI');
      const values = starts.map(
        start =>
          rsi?.points.find(point => point.time_ms === start)?.value ?? null
      );
      const outputs = demoPineOutputs(
        values,
        bars.map(bar => Number(bar.close))
      );
      plots = Object.entries(outputs.plots).map(([name, v]) => ({
        name,
        values: v,
      }));
      fired = new Set(outputs.crossed.map(index => starts[index] ?? -1));
    } else {
      plots = result.plots.map(plot => ({
        name: plot.name,
        values: plot.points.map(point => point.value ?? null),
      }));
      fired = new Set(
        (result.alerts ?? [])
          .filter(event => event.name === pin.alertcondition)
          .map(event => event.time_ms)
      );
    }
    if (!pin.plots?.length && plots.length) {
      pin.plots = plots.map(plot => plot.name);
    }
    if (pin.alertcondition != null) return alertSeries(starts, fired, forming);
    const chosen =
      pin.plot != null ? plots.find(plot => plot.name === pin.plot) : plots[0];
    if (!chosen) {
      throw new ColumnFailure(
        pin.plot != null
          ? `no plot named ${pin.plot}`
          : 'the script plots nothing',
        false
      );
    }
    return plotSeries(chosen.values, forming);
  }

  /**
   * Runs a DEMO built-in indicator through the DEMO study client.
   * @param instrumentId Instrument id.
   * @param pin The column (timeframe).
   * @param scriptId Built-in id.
   * @param inputs Effective inputs.
   * @param limit Bars.
   * @return The result.
   * @throws Error when the run fails.
   */
  private async study(
    instrumentId: string,
    pin: ScreenColumnPin,
    scriptId: string,
    inputs: Readonly<Record<string, JsonValue | undefined>>,
    limit: number
  ): Promise<ScriptResult> {
    const batch = await this.options.studies.runBatch({
      instrument_id: instrumentId,
      // Pins carry the contract timeframe the screen was submitted with.
      tf: pin.tf as Timeframe,
      limit: Math.max(2, limit),
      include_open: true,
      runs: [{script_id: scriptId, inputs: {...inputs}}],
    });
    const [entry] = batch.results;
    if (!entry?.result) throw new Error(entry?.error ?? 'the study failed');
    return entry.result;
  }

  /**
   * Lists the saved setups.
   * @return Setups, oldest first.
   */
  async listSetups(): Promise<ScreenerSetupList> {
    return {setups: copy(this.setups)};
  }

  /**
   * Saves a new setup.
   * @param input Name, screen and view.
   * @return The setup at revision 1.
   * @throws ApiError 422 for a broken rule, 409 at the limit.
   */
  async createSetup(input: ScreenerSetupInput): Promise<ScreenerSetup> {
    const name = checkSetup(input);
    if (this.setups.length >= MAX_SETUPS) {
      throw screenerRefusal(
        409,
        'CONFLICT',
        `a user keeps at most ${MAX_SETUPS} screener setups`
      );
    }
    const now = this.now();
    const setup: ScreenerSetup = {
      setup_id: this.id('setup'),
      name,
      screen: copy(input.screen),
      view: viewOf(input),
      revision: 1,
      created_at_ms: now,
      updated_at_ms: now,
    };
    this.setups.push(setup);
    this.save();
    return copy(setup);
  }

  /**
   * Reads a setup.
   * @param setupId Setup id.
   * @return The setup.
   * @throws ApiError 404 when unknown.
   */
  async getSetup(setupId: string): Promise<ScreenerSetup> {
    return copy(this.setup(setupId));
  }

  /**
   * Looks a setup up.
   * @param setupId Setup id.
   * @return The stored setup.
   * @throws ApiError 404 when unknown.
   */
  private setup(setupId: string): ScreenerSetup {
    const found = this.setups.find(row => row.setup_id === setupId);
    if (!found) {
      throw screenerRefusal(
        404,
        'NOT_FOUND',
        `unknown screener setup ${setupId}`
      );
    }
    return found;
  }

  /**
   * Replaces a setup.
   * @param setupId Setup id.
   * @param input New name, screen, view and revision.
   * @return The setup at the next revision.
   * @throws ApiError 404, 409 for a stale revision, 422 for a broken rule.
   */
  async replaceSetup(
    setupId: string,
    input: ScreenerSetupInput
  ): Promise<ScreenerSetup> {
    const current = this.setup(setupId);
    if (input.revision != null && input.revision !== current.revision) {
      throw screenerRefusal(
        409,
        'CONFLICT',
        `screener setup ${setupId} is at revision ${current.revision}, not ${input.revision}`
      );
    }
    const name = checkSetup(input);
    const changed: ScreenerSetup = {
      ...current,
      name,
      screen: copy(input.screen),
      view: viewOf(input),
      revision: current.revision + 1,
      updated_at_ms: this.now(),
    };
    this.setups = this.setups.map(row =>
      row.setup_id === setupId ? changed : row
    );
    this.save();
    return copy(changed);
  }

  /**
   * Deletes a setup.
   * @param setupId Setup id.
   * @return Completion.
   * @throws ApiError 404 when unknown.
   */
  async removeSetup(setupId: string): Promise<void> {
    this.setup(setupId);
    this.setups = this.setups.filter(row => row.setup_id !== setupId);
    this.save();
  }
}
