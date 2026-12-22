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
import {
  DEFAULT_LINE_BREAK_LINES,
  DEFAULT_PNF_REVERSAL,
  type ChartBar,
  type ChartPort,
  autoBoxSize,
  toKagiStrokes,
  toLineBreaks,
  toPointFigureColumns,
} from '@joseph/chart-core';
import {
  type BarCalendar,
  type CalendarId,
  type Candle,
  type ChartState,
  type ChartType,
  type FeedMode,
  type FeedState,
  type InstrumentId,
  type PriceAdjustment,
  type StreamStatus,
  type Timeframe,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {type ReplayState, replayVisibleBars} from '@joseph/terminal-shell';
import {
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useEffect,
  useState,
} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {isValidStyleBoxSize, isValidStyleCount} from './chart-style-settings';
import {toChartBar} from './chart-bars';
import {
  HISTORY_BARS,
  INITIAL_VISIBLE_BARS,
  type PaneStatus,
} from './chart-pane-model';
import {useStore} from './react-bindings';
import {
  autoRenkoBrickSize,
  isValidRenkoBrickSize,
  toRenkoBricks,
} from './renko';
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

/** Chart types whose display series is transformed from the raw bars. */
const TRANSFORM_CHART_TYPES: ReadonlySet<ChartType> = new Set([
  'renko',
  'kagi',
  'line_break',
  'point_figure',
]);

/**
 * Feeds `bars` to the port as the chart's display series: Renko, Kagi,
 * Line Break and Point & Figure draw series transformed from the raw
 * bars with their saved settings (or the automatic value and the factory
 * default when unset), every other chart type draws the raw bars
 * themselves. Transformed series are display only — `barsRef`, the series
 * cache and the engine stream always carry the raw series.
 * @param port Chart port to feed.
 * @param chart Latest chart state (the display mode).
 * @param bars Bars to display, ascending.
 */
function feedDisplay(
  port: ChartPort,
  chart: ChartState,
  bars: readonly ChartBar[]
): void {
  switch (chart.chart_type) {
    case 'renko': {
      const stored = chart.settings?.renko?.brick_size;
      const size = isValidRenkoBrickSize(stored)
        ? stored
        : autoRenkoBrickSize(bars);
      port.setBars(toRenkoBricks(bars, size));
      return;
    }
    case 'kagi': {
      const reversal = chart.settings?.kagi?.reversal;
      port.setBars(
        toKagiStrokes(
          bars,
          isValidStyleBoxSize(reversal) ? reversal : autoBoxSize(bars)
        )
      );
      return;
    }
    case 'line_break': {
      const lines = chart.settings?.line_break?.lines;
      port.setBars(
        toLineBreaks(
          bars,
          isValidStyleCount(lines) ? lines : DEFAULT_LINE_BREAK_LINES
        )
      );
      return;
    }
    case 'point_figure': {
      const box = chart.settings?.point_figure?.box_size;
      const reversal = chart.settings?.point_figure?.reversal;
      port.setBars(
        toPointFigureColumns(
          bars,
          isValidStyleBoxSize(box) ? box : autoBoxSize(bars),
          isValidStyleCount(reversal) ? reversal : DEFAULT_PNF_REVERSAL
        )
      );
      return;
    }
    default:
      port.setBars(bars);
  }
}

/**
 * Builds the key the display series re-feed follows: the chart type plus
 * the stored transform settings that change the series, so a settings
 * change re-feeds the port without a reload.
 * @param chart Chart state, or undefined before the store catches up.
 * @return Key; equal keys mean equal display inputs.
 */
function displayFeedKey(chart: ChartState | undefined): string {
  const settings = chart?.settings;
  switch (chart?.chart_type) {
    case 'renko':
      return `renko:${settings?.renko?.brick_size ?? 'auto'}`;
    case 'kagi':
      return `kagi:${settings?.kagi?.reversal ?? 'auto'}`;
    case 'line_break':
      return `line_break:${settings?.line_break?.lines ?? 'default'}`;
    case 'point_figure':
      return `point_figure:${settings?.point_figure?.box_size ?? 'auto'}:${settings?.point_figure?.reversal ?? 'default'}`;
    default:
      return chart?.chart_type ?? 'candles';
  }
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
  // Display mode comes from the workspace store so a chart type or style
  // setting change re-feeds the port without a reload; the raw series, the
  // cache and the stream stay untouched.
  const workspace = useStore(runtime.workspace);
  const chartState = workspace.charts.find(entry => entry.chart_id === chartId);
  const displayKey = displayFeedKey(chartState ?? chartRef.current);
  const replaying = useStore(runtime.replay)[chartId] !== undefined;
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
      feedDisplay(port, chartRef.current, barsRef.current);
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
          feedDisplay(port, chartRef.current, barsRef.current);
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
          feedDisplay(port, chartRef.current, shown);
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
            error:
              error instanceof Error
                ? error.message
                : translate('Request failed'),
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
        if (TRANSFORM_CHART_TYPES.has(chartRef.current.chart_type)) {
          // A transformed series is not a per-bar patch: one candle can
          // extend or finish none, one or many strokes, lines or columns,
          // so the display series is re-fed whole.
          feedDisplay(port, chartRef.current, bars);
        } else {
          port.updateBar(bar);
        }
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

  // A chart type or style setting change, or the end of a replay, re-feeds
  // the display series from the raw bars; nothing is refetched.
  useEffect(() => {
    if (!port) return;
    const shown = replayVisibleBars(barsRef.current, replayRef.current);
    shownRef.current = shown;
    feedDisplay(port, chartRef.current, shown);
    // displayKey and replaying are re-render triggers, not reads.
  }, [port, displayKey, replaying, chartRef, barsRef, shownRef, replayRef]);

  return {status, priceAdjustment, barCount, setLoadAttempt};
}
