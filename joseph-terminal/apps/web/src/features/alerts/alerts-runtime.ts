/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Feature-scoped state of the alerts feature shared by the
 * alert manager, the chart (alert lines, the "+" and the context menu) and
 * the alert host (dialog, pop-ups and sound): the alert jobs, the dialog
 * request, the fired-alert pop-ups, the sound and line settings, and the
 * undo history of alert lines moved on the chart.
 */

import {
  parseInstrumentId,
  type AlertJob,
  type AlertJobInput,
  type AlertSubscription,
  type ScriptVersion,
  type Signal,
  type Timeframe,
} from '@joseph/contracts';
import {
  createStore,
  type Disposer,
  type ReadableStore,
  type StudyAlertRequest,
  type WritableStore,
} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import type {WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {
  catalogCondition,
  ownedCondition,
  type AlertCondition,
} from './alert-model';
import {
  AlertMoveHistory,
  DEFAULT_ALERT_LINE_STYLE,
  movedInput,
  readLineStyle,
  roundPrice,
  type AlertLineStyle,
  type AlertMove,
} from './alert-lines';
import {
  AlertSoundPlayer,
  DEFAULT_SOUND,
  clampRepeat,
  isTone,
  soundFor,
  webAudioOut,
  type AudioOut,
  type SoundSpec,
} from './sound';

/** What a new alert's dialog starts with. */
export interface AlertPrefill {
  /** Symbol. */
  instrumentId: string;
  /** Timeframe. */
  timeframe: Timeframe;
  /** Price alert level (decimal string), when created at a price. */
  price?: string;
  /** Study the alert watches, when created from a study. */
  study?: StudyAlertRequest;
}

/** The dialog to show. */
export type AlertDialogRequest =
  {mode: 'new'; prefill: AlertPrefill | null} | {mode: 'edit'; job: AlertJob};

/** One pop-up card. */
export interface AlertPopup {
  /** Key (the signal id, or `moved:<n>`). */
  key: string;
  /** Fired alert, or null for a notice. */
  signal: Signal | null;
  /** Alert job that fired, when known. */
  job: AlertJob | null;
  /** Notice text (moved alerts). */
  text?: string;
  /** Shown since (UTC ms). */
  shownMs: number;
}

/** In-app alert settings (stored with the feature's settings). */
export interface AlertAppSettings {
  /** Whether a fired alert shows a pop-up card. */
  popups: boolean;
  /** Whether fired alerts play a sound. */
  sound: boolean;
  /** Default tone, repeat and volume. */
  defaults: SoundSpec;
  /** Alert line style. */
  lines: AlertLineStyle;
}

/** Defaults: pop-ups and sound on, Chime until stopped at 80 %. */
export const DEFAULT_APP_SETTINGS: AlertAppSettings = {
  popups: true,
  sound: true,
  defaults: DEFAULT_SOUND,
  lines: DEFAULT_ALERT_LINE_STYLE,
};

/**
 * Reads stored in-app settings defensively.
 * @param stored Stored value (part of the feature's settings).
 * @return Settings; invalid fields take their defaults.
 */
export function readAppSettings(stored: unknown): AlertAppSettings {
  const value = (stored ?? {}) as Record<string, unknown>;
  const defaults = (value.defaults ?? {}) as Record<string, unknown>;
  const volume = defaults.volume;
  return {
    popups: typeof value.popups === 'boolean' ? value.popups : true,
    sound: typeof value.sound === 'boolean' ? value.sound : true,
    defaults: {
      tone: isTone(defaults.tone) ? defaults.tone : DEFAULT_SOUND.tone,
      repeat: clampRepeat(defaults.repeat, DEFAULT_SOUND.repeat),
      volume:
        typeof volume === 'number' && Number.isFinite(volume)
          ? Math.min(Math.max(volume, 0), 1)
          : DEFAULT_SOUND.volume,
    },
    lines: readLineStyle(value.lines),
  };
}

/**
 * Finds the job a fired alert came from: alert signals key their job id
 * as one `|`-separated part of their deduplication key.
 * @param signal Signal.
 * @param jobs Known jobs.
 * @return Job, or null.
 */
export function jobOfSignal(
  signal: Signal,
  jobs: readonly AlertJob[]
): AlertJob | null {
  const parts = new Set(signal.dedupe_key.split('|'));
  return jobs.find(job => parts.has(job.job_id)) ?? null;
}

/** Most pop-ups shown at once. */
const MAX_POPUPS = 5;
/** A fired alert older than this when first seen gets no pop-up. */
const FRESH_MS = 120_000;

/** Runtime state of the alerts feature. */
export interface AlertsRuntime {
  /** Alert jobs, or null until loaded. */
  jobs: WritableStore<readonly AlertJob[] | null>;
  /** Load error, or null. */
  error: WritableStore<string | null>;
  /** Conditions offered by the dialog (catalog alerts, owned scripts). */
  conditions: WritableStore<readonly AlertCondition[]>;
  /** Notification destinations. */
  destinations: WritableStore<readonly AlertSubscription[]>;
  /** Dialog to show, or null. */
  dialog: WritableStore<AlertDialogRequest | null>;
  /** Number of mounted dialog hosts (the status-bar host claims it). */
  hosts: WritableStore<number>;
  /** Pop-up cards, oldest first. */
  popups: WritableStore<readonly AlertPopup[]>;
  /** In-app settings. */
  settings: WritableStore<AlertAppSettings>;
  /** Sound player. */
  player: AlertSoundPlayer;
  /** Whether the sound is muted (mirrors the player). */
  muted: ReadableStore<boolean>;
  /** Moves of alert lines. */
  history: AlertMoveHistory;
  /**
   * Reloads the jobs.
   * @return Promise resolving when done; failures go to `error`.
   */
  reload(): Promise<void>;
  /**
   * Saves a job and reloads.
   * @param body Request.
   * @param id Job to replace.
   * @return Saved job.
   * @throws The server's error.
   */
  save(body: AlertJobInput, id?: string): Promise<AlertJob>;
  /**
   * Deletes a job and reloads.
   * @param id Job id.
   * @return Promise resolving when done.
   * @throws The server's error.
   */
  remove(id: string): Promise<void>;
  /**
   * Moves a price alert to a chart price (rounded to the tick) and records
   * the move for undo.
   * @param jobId Job id.
   * @param price Display price from the chart.
   * @return Promise resolving when saved; failures are notified.
   */
  move(jobId: string, price: number): Promise<void>;
  /**
   * Undoes the newest move.
   * @return Whether a move was undone.
   */
  undo(): Promise<boolean>;
  /**
   * Redoes the newest undone move.
   * @return Whether a move was redone.
   */
  redo(): Promise<boolean>;
  /**
   * Opens a new alert's dialog for a chart price (rounded to the tick).
   * @param instrumentId Symbol.
   * @param timeframe Timeframe.
   * @param price Display price, or null for the last price.
   * @return Promise resolving when the dialog is open.
   */
  createAt(
    instrumentId: string,
    timeframe: Timeframe,
    price: number | null
  ): Promise<void>;
  /**
   * Shows pop-ups and rings for alert signals not seen before. The first
   * call only records what is already there (history gets no pop-ups),
   * unless `live` says the signals just fired.
   * @param signals Signals from a poll or the stream.
   * @param options `live`: the signals fired just now (the stream).
   */
  notice(signals: readonly Signal[], options?: {live?: boolean}): void;
  /**
   * Closes a pop-up and stops its sound.
   * @param key Pop-up key.
   */
  dismiss(key: string): void;
  /**
   * Returns the tick size of an instrument (cached).
   * @param instrumentId Instrument id.
   * @return Tick size, `0.01` when unknown.
   */
  tickSize(instrumentId: string): Promise<string>;
  /** Stops timers and subscriptions. */
  dispose(): void;
}

/**
 * Creates the alerts runtime.
 * @param ctx Feature context.
 * @param options `stored` settings, `audio` output factory (null: none),
 *     `announce` (false in pop-out windows: only the main window shows
 *     pop-ups and rings) and `onSettings` to persist settings changes.
 * @return Runtime; call `dispose` to stop it.
 */
export function createAlertsRuntime(
  ctx: WebFeatureContext,
  options: {
    stored?: unknown;
    audio?: () => AudioOut | null;
    announce?: boolean;
    onSettings?: (settings: AlertAppSettings) => void;
  } = {}
): AlertsRuntime {
  const scripts = ctx.clients.scripts;
  const jobs = createStore<readonly AlertJob[] | null>(null);
  const error = createStore<string | null>(null);
  const conditions = createStore<readonly AlertCondition[]>([]);
  const destinations = createStore<readonly AlertSubscription[]>([]);
  const dialog = createStore<AlertDialogRequest | null>(null);
  const hosts = createStore(0);
  const popups = createStore<readonly AlertPopup[]>([]);
  const settings = createStore(readAppSettings(options.stored));
  const history = new AlertMoveHistory();
  const ticks = new Map<string, string>();
  const seen = new Set<string>();
  const startedMs = Date.now();
  let primed = false;
  let audio: AudioOut | null | undefined;
  const audioFactory =
    options.audio ??
    (() => {
      const Context =
        typeof window === 'undefined'
          ? undefined
          : (window.AudioContext ??
            (window as unknown as {webkitAudioContext?: typeof AudioContext})
              .webkitAudioContext);
      return Context ? webAudioOut(new Context()) : null;
    });
  const player = new AlertSoundPlayer(() => {
    if (audio === undefined) {
      try {
        audio = audioFactory();
      } catch {
        audio = null;
      }
    }
    return audio;
  });
  const muted = createStore(false);
  const disposers: Disposer[] = [
    player.subscribe(() => void muted.set(player.isMuted())),
    settings.subscribe(value => void options.onSettings?.(value)),
  ];
  let moveSeq = 0;
  const timers = new Set<ReturnType<typeof setTimeout>>();
  disposers.push(() => {
    for (const timer of timers) {
      clearTimeout(timer);
    }
    timers.clear();
  });

  const reload = async () => {
    try {
      jobs.set(await scripts.alerts());
      error.set(null);
    } catch (err) {
      error.set(errorMessage(err));
    }
  };

  const tickSize = async (instrumentId: string): Promise<string> => {
    const cached = ticks.get(instrumentId);
    if (cached) return cached;
    try {
      const parts = parseInstrumentId(instrumentId);
      const {instruments} = await ctx.clients.market.listInstruments({
        venue: parts.venue,
        q: parts.venueMarketId,
      });
      const found = instruments.find(i => i.instrument_id === instrumentId);
      if (found) {
        ticks.set(instrumentId, found.tick_size);
        return found.tick_size;
      }
    } catch {
      // Fall back below.
    }
    return '0.01';
  };

  const setLevel = async (jobId: string, value: string): Promise<void> => {
    const job = jobs.get()?.find(j => j.job_id === jobId);
    if (!job?.price) {
      throw new Error(
        translate('This alert no longer exists.', 'features-other')
      );
    }
    // Show the new level at once; the reload after saving confirms it.
    jobs.update(list =>
      (list ?? []).map(j =>
        j.job_id === jobId && j.price ? {...j, price: {...j.price, value}} : j
      )
    );
    try {
      await scripts.saveAlert(movedInput(job, value), jobId);
    } finally {
      await reload();
    }
  };

  const pushNotice = (text: string) => {
    moveSeq += 1;
    const key = `moved:${moveSeq}`;
    popups.update(list => [
      ...list.filter(p => p.signal !== null || !p.key.startsWith('moved:')),
      {key, signal: null, job: null, text, shownMs: Date.now()},
    ]);
    const timer = setTimeout(() => {
      timers.delete(timer);
      popups.update(list => list.filter(p => p.key !== key));
    }, 8000);
    timers.add(timer);
  };

  const runtime: AlertsRuntime = {
    jobs,
    error,
    conditions,
    destinations,
    dialog,
    hosts,
    popups,
    settings,
    player,
    muted,
    history,
    reload,
    async save(body, id) {
      const job = await scripts.saveAlert(body, id);
      await reload();
      return job;
    },
    async remove(id) {
      await scripts.deleteAlert(id);
      history.forget(id);
      await reload();
    },
    async move(jobId, price) {
      const job = jobs.get()?.find(j => j.job_id === jobId);
      if (!job?.price) return;
      const value = roundPrice(price, await tickSize(job.instrument_id));
      const from = job.price.value;
      if (value === from) return;
      try {
        await setLevel(jobId, value);
        history.record({jobId, from, to: value});
        pushNotice(
          translate('Alert moved to {{value}}', 'features-other', {value})
        );
      } catch (err) {
        ctx.notifier.notify(
          translate(
            'The alert could not be moved: {{error}}',
            'features-other',
            {
              error: errorMessage(err),
            }
          ),
          'error'
        );
      }
    },
    async undo() {
      return apply(history.undo(), 'undo');
    },
    async redo() {
      return apply(history.redo(), 'redo');
    },
    async createAt(instrumentId, timeframe, price) {
      let value: number | null = price;
      if (value === null) {
        try {
          const snapshot = await ctx.clients.market.getSnapshot(instrumentId);
          const text = snapshot.last ?? snapshot.mark ?? null;
          value = text !== null ? Number(text) : null;
        } catch {
          value = null;
        }
      }
      const tick = await tickSize(instrumentId);
      dialog.set({
        mode: 'new',
        prefill: {
          instrumentId,
          timeframe,
          ...(value !== null && Number.isFinite(value)
            ? {price: roundPrice(value, tick)}
            : {}),
        },
      });
    },
    notice(signals, {live = false} = {}) {
      const fresh: Signal[] = [];
      const since = Math.max(startedMs, Date.now() - FRESH_MS);
      for (const signal of signals) {
        if (seen.has(signal.signal_id)) continue;
        seen.add(signal.signal_id);
        // The first load is history: no pop-ups for it.
        if ((!primed && !live) || signal.kind !== 'CUSTOM_ALERT') continue;
        if (!live && signal.evaluated_at_ms < since) continue;
        fresh.push(signal);
      }
      if (!live) primed = true;
      if (fresh.length === 0 || options.announce === false) return;
      const current = settings.get();
      const known = jobs.get() ?? [];
      const shownMs = Date.now();
      const cards = fresh.map(signal => ({
        key: signal.signal_id,
        signal,
        job: jobOfSignal(signal, known),
        shownMs,
      }));
      if (current.popups) {
        popups.update(list => [...list, ...cards].slice(-MAX_POPUPS));
      }
      if (current.sound) {
        const newest = cards.at(-1);
        if (newest) {
          player.ring(
            newest.key,
            soundFor(current.defaults, newest.job?.sound)
          );
        }
      }
    },
    dismiss(key) {
      player.stop(key);
      popups.update(list => list.filter(p => p.key !== key));
    },
    tickSize,
    dispose() {
      player.stopAll();
      for (const dispose of disposers.splice(0).reverse()) {
        dispose();
      }
    },
  };

  /**
   * Applies an undo or redo step.
   * @param move Step, or null when there is none.
   * @param direction Which operation.
   * @return Whether the step was applied.
   */
  async function apply(
    move: AlertMove | null,
    direction: 'undo' | 'redo'
  ): Promise<boolean> {
    if (!move) return false;
    const value = direction === 'undo' ? move.from : move.to;
    try {
      await setLevel(move.jobId, value);
      pushNotice(
        direction === 'undo'
          ? translate('Undid alert move: {{value}}', 'features-other', {value})
          : translate('Redid alert move: {{value}}', 'features-other', {value})
      );
      return true;
    } catch (err) {
      history.restore(move, direction);
      ctx.notifier.notify(
        direction === 'undo'
          ? translate(
              'The alert move could not be undone: {{error}}',
              'features-other',
              {
                error: errorMessage(err),
              }
            )
          : translate(
              'The alert move could not be redone: {{error}}',
              'features-other',
              {
                error: errorMessage(err),
              }
            ),
        'error'
      );
      return false;
    }
  }

  // Conditions and destinations for the dialog, loaded once.
  void Promise.all([
    scripts.catalog('alert'),
    scripts.list().catch(() => ({scripts: [] as ScriptVersion[]})),
    ctx.clients.strategy
      .listAlertSubscriptions()
      .catch(() => ({subscriptions: [] as AlertSubscription[]})),
  ]).then(
    ([catalog, mine, subs]) => {
      conditions.set([
        ...catalog.scripts.filter(s => s.enabled).map(catalogCondition),
        ...mine.scripts
          .filter(s => ['alert', 'indicator', 'strategy'].includes(s.kind))
          .map(ownedCondition),
      ]);
      destinations.set(subs.subscriptions);
    },
    (err: unknown) => void error.set(errorMessage(err))
  );
  void reload();
  const timer = setInterval(() => void reload(), 30_000);
  disposers.push(() => void clearInterval(timer));
  return runtime;
}
