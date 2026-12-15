/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's candle history: the first request starts
 * at once, in parallel with the chart library import; the history effect
 * adopts a cached series or a started request, loads and revalidates
 * pages, follows the live stream and stream status, and refreshes the
 * price basis after corporate actions.
 */

'use client';
import {type ChartBar, type ChartPort} from '@joseph/chart-core';
import {
  type BarCalendar,
  type CalendarId,
  type Candle,
  type ChartState,
  type FeedMode,
  type FeedState,
  type InstrumentId,
  type PriceAdjustment,
  type StreamStatus,
  type Timeframe,
} from '@joseph/contracts';
import {type ReplayState, replayVisibleBars} from '@joseph/terminal-shell';
import {
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useEffect,
  useState,
} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {toChartBar} from './chart-bars';
import {
  HISTORY_BARS,
  INITIAL_VISIBLE_BARS,
  type PaneStatus,
} from './chart-pane-model';
import {seriesCache, seriesKey} from './series-cache';

/** Inputs of the candle history hook. */
export interface CandleHistoryInputs {
  /** Chart port (null before mount). */
  port: ChartPort | null;
  /** Runtime whose market client and stream feed the pane. */
  runtime: TerminalRuntime;
  /** Chart identity. */
  chartId: string;
  /** Instrument of the chart. */
  instrumentId: InstrumentId;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Requested feed mode. */
  feedMode: FeedMode;
  /** Loaded bars, ascending (read and written by the history effect). */
  barsRef: RefObject<ChartBar[]>;
  /** Bars displayed (truncated during replay). */
  shownRef: RefObject<readonly ChartBar[]>;
  /** Page loader installed for the viewport (null between loads). */
  loadEarlierRef: RefObject<((fromMs: number) => void) | null>;
  /** Replay state (read on every bar). */
  replayRef: RefObject<ReplayState | null>;
  /** Session calendar of the instrument. */
  calendarRef: RefObject<BarCalendar>;
  /** Latest chart state (for the saved visible range). */
  chartRef: RefObject<ChartState>;
  /** Calendar id of the instrument (for session prefetch). */
  calendarIdRef: RefObject<CalendarId>;
  /** Sets the latest bar of the series. */
  setLastBar: Dispatch<SetStateAction<ChartBar | null>>;
  /** Clears the hovered bar when the series is (re)loaded. */
  setHover: Dispatch<SetStateAction<ChartBar | null>>;
}

/** State of the candle history hook. */
export interface CandleHistoryState {
  /** Load status of the pane. */
  status: PaneStatus;
  /** Price adjustment of the loaded history, or null. */
  priceAdjustment: PriceAdjustment | null;
  /** Number of loaded bars. */
  barCount: number;
  /** Raises the load attempt, restarting the history effect. */
  setLoadAttempt: Dispatch<SetStateAction<number>>;
}

/**
 * Loads the chart's candle history and follows the live stream. A backend
 * failure never falls back to synthetic data; a recently viewed series is
 * drawn at once from the cache while a fresh batch revalidates it.
 * @param inputs Hook inputs.
 * @return The pane's load status, price adjustment, bar count and retry.
 */
export function useCandleHistory(
  inputs: CandleHistoryInputs
): CandleHistoryState {
  const {
    barsRef,
    calendarIdRef,
    calendarRef,
    chartId,
    chartRef,
    feedMode,
    instrumentId,
    loadEarlierRef,
    port,
    replayRef,
    runtime,
    setHover,
    setLastBar,
    shownRef,
    timeframe,
  } = inputs;
  const [status, setStatus] = useState<PaneStatus>({
    phase: 'loading',
    feedState: 'CONNECTING',
    error: null,
    lastUpdateMs: null,
  });
  const [priceAdjustment, setPriceAdjustment] =
    useState<PriceAdjustment | null>(null);
  const [barCount, setBarCount] = useState(0);
  const [loadAttempt, setLoadAttempt] = useState(0);

  // The first candle request starts at once, in parallel with the chart
  // library import; the history effect below adopts it once the port is up.
  useEffect(() => {
    if (replayRef.current) return;
    const cache = seriesCache(runtime);
    const key = seriesKey(instrumentId, timeframe, feedMode);
    cache.prefetch(key, signal =>
      runtime.clients.market.getCandles({
        instrumentId,
        timeframe,
        limit: HISTORY_BARS,
        signal,
      })
    );
    // Changing the series cancels a request its pane did not adopt.
    return () => void cache.drop(key);
  }, [instrumentId, timeframe, feedMode, runtime, replayRef]);

  // History and stream. A backend failure never falls back to synthetic data.
  useEffect(() => {
    if (!port) return;
    let alive = true;
    const cache = seriesCache(runtime);
    const cacheKey = seriesKey(instrumentId, timeframe, feedMode);
    let adoptable = true;
    let keepRange = false;
    const historyController = new AbortController();
    let loadingHistory = false;
    let loadingEarlier = false;
    let exhausted = false;
    let retryAfterMs = 0;
    let priceBasis: string | null = null;
    let basisRefreshAfter: number | undefined;
    const snapshotUpdates = new Map<number, ChartBar>();
    setPriceAdjustment(null);
    setStatus({
      phase: 'loading',
      feedState: 'CONNECTING',
      error: null,
      lastUpdateMs: null,
    });
    barsRef.current = [];
    shownRef.current = [];
    setBarCount(0);
    port.setBars([]);
    let lastAdjustment: PriceAdjustment | null = null;
    /**
     * Records what the pane shows, for an instant redraw on a later visit.
     * @param feedState Feed state of the bars.
     */
    const remember = (feedState: FeedState): void => {
      if (priceBasis === null) return;
      cache.set(cacheKey, {
        bars: barsRef.current,
        basis: priceBasis,
        priceAdjustment: lastAdjustment,
        feedState,
        refreshAfterMs: basisRefreshAfter,
        savedAtMs: Date.now(),
      });
    };
    // A recently viewed series is drawn at once; the batch below revalidates.
    const cached = replayRef.current ? undefined : cache.get(cacheKey);
    if (cached && cached.bars.length > 0) {
      priceBasis = cached.basis;
      basisRefreshAfter = cached.refreshAfterMs;
      lastAdjustment = cached.priceAdjustment;
      setPriceAdjustment(cached.priceAdjustment);
      barsRef.current = [...cached.bars];
      shownRef.current = barsRef.current;
      setBarCount(barsRef.current.length);
      port.setBars(barsRef.current);
      const saved = chartRef.current.visible_range;
      const lastStart = barsRef.current.at(-1)?.timeMs;
      const first =
        barsRef.current[
          Math.max(0, barsRef.current.length - INITIAL_VISIBLE_BARS)
        ];
      if (saved) {
        port.setVisibleRange({fromMs: saved.from_ms, toMs: saved.to_ms});
      } else if (first && lastStart !== undefined) {
        port.setVisibleRange({
          fromMs: first.timeMs,
          toMs: calendarRef.current.shift(timeframe, lastStart, 6),
        });
      }
      keepRange = true;
      setStatus({
        phase: 'ready',
        feedState: cached.feedState,
        error: null,
        lastUpdateMs: cached.savedAtMs,
      });
    }
    /** Loads the next page when the viewport reaches the first loaded bars. */
    const loadEarlier = (fromMs: number): void => {
      const bars = barsRef.current;
      const oldest = bars[0]?.timeMs;
      if (
        oldest === undefined ||
        loadingHistory ||
        loadingEarlier ||
        exhausted ||
        replayRef.current
      ) {
        return;
      }
      const threshold = calendarRef.current.shift(timeframe, oldest, 50);
      if (fromMs > threshold || Date.now() < retryAfterMs) return;
      loadingEarlier = true;
      void runtime.clients.market
        .getCandles({
          instrumentId,
          timeframe,
          toMs: oldest,
          limit: HISTORY_BARS,
          signal: historyController.signal,
        })
        .then(batch => {
          if (!alive) return;
          const incomingBasis = `${batch.price_adjustment ?? 'unknown'}:${batch.price_adjustment_epoch_ms ?? ''}`;
          if (priceBasis !== incomingBasis) {
            // Corporate actions can rebase every previously loaded page.
            setLoadAttempt(attempt => attempt + 1);
            return;
          }
          const earlier = batch.candles
            .map(toChartBar)
            .filter(bar => bar.timeMs < oldest);
          if (earlier.length === 0) {
            exhausted = true;
            return;
          }
          const visible = port.serialize().visibleRange;
          const merged = new Map<number, ChartBar>();
          for (const bar of [...earlier, ...barsRef.current]) {
            merged.set(bar.timeMs, bar);
          }
          barsRef.current = [...merged.values()].sort(
            (a, b) => a.timeMs - b.timeMs
          );
          shownRef.current = barsRef.current;
          setBarCount(barsRef.current.length);
          port.setBars(barsRef.current);
          if (visible) port.setVisibleRange(visible);
          remember(liveState ?? batchState);
        })
        .catch(() => {
          if (alive) retryAfterMs = Date.now() + 5_000;
        })
        .finally(() => {
          loadingEarlier = false;
        });
    };
    loadEarlierRef.current = loadEarlier;
    setLastBar(barsRef.current.at(-1) ?? null);
    setHover(null);
    let batchState: FeedState = 'CONNECTING';
    let liveState: FeedState | null = null;
    /** Fetches one snapshot at a time, preserving any newer socket bars. */
    const load = (): void => {
      if (loadingHistory || !alive) return;
      loadingHistory = true;
      snapshotUpdates.clear();
      const adopted = adoptable ? cache.adopt(cacheKey) : undefined;
      adoptable = false;
      if (adopted) {
        historyController.signal.addEventListener(
          'abort',
          () => void adopted.controller.abort(),
          {once: true}
        );
      }
      void (
        adopted?.batch ??
        runtime.clients.market.getCandles({
          instrumentId,
          timeframe,
          limit: HISTORY_BARS,
          signal: historyController.signal,
        })
      )
        .then(batch => {
          if (!alive) return;
          const incomingBasis = `${batch.price_adjustment ?? 'unknown'}:${batch.price_adjustment_epoch_ms ?? ''}`;
          // Older pages survive refreshes only while their price basis agrees.
          const cached = priceBasis === incomingBasis ? barsRef.current : [];
          const merged = new Map(cached.map(bar => [bar.timeMs, bar]));
          for (const candle of batch.candles) {
            const bar = toChartBar(candle);
            merged.set(bar.timeMs, bar);
          }
          for (const bar of snapshotUpdates.values()) {
            merged.set(bar.timeMs, bar);
          }
          priceBasis = incomingBasis;
          basisRefreshAfter = batch.price_adjustment_refresh_after_ms;
          lastAdjustment = batch.price_adjustment ?? null;
          setPriceAdjustment(lastAdjustment);
          const bars = [...merged.values()].sort((a, b) => a.timeMs - b.timeMs);
          barsRef.current = bars;
          const shown = replayVisibleBars(bars, replayRef.current);
          shownRef.current = shown;
          setBarCount(bars.length);
          port.setBars(shown);
          const saved = chartRef.current.visible_range;
          const first = bars[Math.max(0, bars.length - INITIAL_VISIBLE_BARS)];
          const lastStart = bars.at(-1)?.timeMs;
          // Sessions covering the loaded bars (and a margin) from the engine.
          if (bars[0] && lastStart !== undefined) {
            runtime.calendars.prefetch(
              calendarIdRef.current,
              bars[0].timeMs,
              lastStart
            );
          }
          if (keepRange) {
            // Revalidating a series drawn from the cache: the user may
            // already have scrolled it.
            keepRange = false;
          } else if (saved) {
            port.setVisibleRange({fromMs: saved.from_ms, toMs: saved.to_ms});
          } else if (first && lastStart !== undefined) {
            port.setVisibleRange({
              fromMs: first.timeMs,
              toMs: calendarRef.current.shift(timeframe, lastStart, 6),
            });
          } else {
            port.fitContent();
          }
          setLastBar(bars.at(-1) ?? null);
          batchState = batch.feed_state;
          remember(liveState ?? batch.feed_state);
          setStatus({
            phase: bars.length ? 'ready' : 'empty',
            feedState: liveState ?? batch.feed_state,
            error: null,
            lastUpdateMs: Date.now(),
          });
        })
        .catch((error: unknown) => {
          if (!alive) return;
          setStatus(previous => ({
            ...previous,
            phase: barsRef.current.length ? 'ready' : 'error',
            feedState: liveState ?? 'UNAVAILABLE',
            error: error instanceof Error ? error.message : 'Request failed',
          }));
        })
        .finally(() => {
          loadingHistory = false;
        });
    };
    void load();
    const unsubscribe = runtime.clients.marketStream.subscribe(
      [
        {
          channel: 'candles',
          instrument_id: instrumentId,
          timeframe,
          feed_mode: feedMode,
        },
      ],
      envelope => {
        if (!alive) return;
        if (envelope.type === 'snapshot_required') {
          void load();
          return;
        }
        if (envelope.type !== 'candle.updated') return;
        // The stream contract types payloads loosely; a `candle.updated`
        // payload is a candle, and it is checked against this chart below.
        const candle = envelope.payload as unknown as Candle;
        if (
          candle.instrument_id !== instrumentId ||
          candle.timeframe !== timeframe
        ) {
          return;
        }
        liveState = candle.feed_state;
        const bar = toChartBar(candle);
        if (loadingHistory) snapshotUpdates.set(bar.timeMs, bar);
        const bars = barsRef.current;
        const last = bars.at(-1);
        if (last && bar.timeMs < last.timeMs) return;
        if (last && bar.timeMs === last.timeMs) bars[bars.length - 1] = bar;
        else bars.push(bar);
        // A closed bar adds a point to engine-backed drawings (VWAP...).
        if (bar.final || (last && bar.timeMs > last.timeMs)) {
          runtime.drawing.series.get(chartId)?.refresh();
        }
        setBarCount(bars.length);
        // During replay new bars are kept but stay hidden behind the cursor.
        if (replayRef.current) return;
        shownRef.current = bars;
        port.updateBar(bar);
        setLastBar(bar);
        setStatus(s => ({
          ...s,
          phase: 'ready',
          feedState: candle.feed_state,
          lastUpdateMs: Date.now(),
        }));
      }
    );
    const offStatus = runtime.clients.marketStream.onStatus(
      (next: StreamStatus) => {
        // A dropped stream makes displayed live data stale until it resumes.
        if (next === 'RECONNECTING' && batchState !== 'DEMO') {
          setStatus(s => ({
            ...s,
            feedState: s.phase === 'ready' ? 'STALE' : s.feedState,
          }));
        }
      }
    );
    // Adjusted history may change after the next corporate-action session.
    const basisTimer = setInterval(() => {
      if (basisRefreshAfter !== undefined && Date.now() >= basisRefreshAfter) {
        load();
      }
    }, 30_000);
    return () => {
      alive = false;
      clearInterval(basisTimer);
      historyController.abort();
      loadEarlierRef.current = null;
      unsubscribe();
      offStatus();
    };
  }, [
    port,
    instrumentId,
    timeframe,
    feedMode,
    runtime,
    chartId,
    loadAttempt,
    barsRef,
    shownRef,
    loadEarlierRef,
    replayRef,
    calendarRef,
    chartRef,
    calendarIdRef,
    setLastBar,
    setHover,
  ]);

  return {status, priceAdjustment, barCount, setLoadAttempt};
}
