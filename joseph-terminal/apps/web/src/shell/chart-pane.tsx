/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview One chart pane: mounts the chart port, loads candles,
 * follows the stream, hosts drawings and feature overlay layers, and keeps
 * provenance visible at all times.
 *
 * The pane is a labelled region (`Chart <symbol> <timeframe>`); pressing
 * anywhere in it makes it the active chart. The canvas is a labelled image
 * whose caption repeats the region label and reports the finality of the
 * latest bar. Header controls are native buttons and a labelled select. Load
 * errors are announced with `role="alert"`, a stale feed with
 * `role="status"`.
 */

'use client';
import {themeFromCss, type ChartBar, type ChartPort} from '@joseph/chart-core';
import {
  EXCHANGE_HOURS,
  instrumentCalendarId,
  isExchangeCalendar,
  parseInstrumentId,
  stepDecimals as decimalsOf,
  type Candle,
  type ChartState,
  type Instrument,
} from '@joseph/contracts';
import {
  barCountdown,
  chooseReplayStart,
  formatCountdown,
  nextReplaySpeed,
  resolveChartSettings,
  replayAsOfMs,
  replayAtEnd,
  replayVisibleBars,
  stepReplay,
  type ReplayState,
} from '@joseph/terminal-shell';
import {measureLines} from '@joseph/drawing-core';
import {PriceScalePlus} from './price-scale-plus';
import {StudyLegend, useStudyRuns} from './python-studies';
import {ScriptTooltip} from './script-tooltip';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {toChartBar as candleToBar} from './chart-bars';
import {
  sessionBreakTimeZone,
  useCompare,
  useSessionSeparators,
} from './chart-pane-hooks';
import {ChartPaneHeader} from './chart-pane-header';
import {useCandleHistory} from './chart-pane-hooks-feed';
import {useDrawingController} from './chart-pane-hooks-drawing';
import {useChartInteractions} from './chart-pane-hooks-interactions';
import {useFeatureLayers} from './chart-pane-hooks-layers';
import {
  PANE_SHARES_PANEL_KEY,
  chartCanvasCaption,
  cssVar,
  type PaneMenu,
} from './chart-pane-model';
import {ChartPaneOverlays} from './chart-pane-overlays';
import {ChartDataWindow, studyDataRows} from './data-window';
import {pythonState} from './python-state';
import {studyName, useStudyCatalog} from './study-catalog';
import {DrawingStyleBar} from './drawing-style-bar';
import {displayTickSize, formatVolume} from './format';
import {chartFeedState} from './feed-status';
import {useBarCalendar} from './market-status';
import {isRateInstrument, marketGroupOf, venueAccess} from './markets';
import {useVenueCapabilities} from './venue-capabilities';
import {ProvenanceRibbon} from './provenance';
import {useStore} from './react-bindings';
import {ReplayBar} from './replay-bar';
import {useStrategyPreview} from './strategy-preview';
import {useExecutionMarks} from './execution-marks-layer';
import {
  appearanceFor,
  largeNumberStyle,
  resolveTimeZone,
} from './chart-appearance';
import {ScaleButtons} from './price-scale-menu';
import {useScaleLabels} from './scale-labels';

export {PANE_SHARES_PANEL_KEY} from './chart-pane-model';
export type {PaneMenu} from './chart-pane-model';

/**
 * Converts a contract candle to a render bar.
 * @param candle Contract candle.
 * @return Bar with display numbers only.
 */
export function toChartBar(candle: Candle): ChartBar {
  return candleToBar(candle);
}

/** Pane props. */
interface ChartPaneProps {
  /** Chart state from the workspace. */
  chart: ChartState;
  /** Whether this is the active chart. */
  active: boolean;
  /** Runtime. */
  runtime: TerminalRuntime;
  /** Opens the context menu (null closes it). */
  onMenu: (chartId: string, menu: PaneMenu | null) => void;
  /** Extra header buttons (e.g. open in another window). */
  headerActions?: ReactNode;
}

/**
 * Renders one chart pane.
 * @param props Props.
 * @return Pane element.
 */
export function ChartPane({
  chart,
  active,
  runtime,
  onMenu,
  headerActions,
}: ChartPaneProps): ReactElement {
  const hostRef = useRef<HTMLDivElement>(null);
  const [port, setPort] = useState<ChartPort | null>(null);
  const [instrument, setInstrument] = useState<Instrument | null>(null);
  const [hover, setHover] = useState<ChartBar | null>(null);
  const [lastBar, setLastBar] = useState<ChartBar | null>(null);
  const [now, setNow] = useState(() => Date.now());
  // Refs carry the latest values into chart and stream callbacks without
  // re-subscribing them on every render.
  const barsRef = useRef<ChartBar[]>([]);
  const loadEarlierRef = useRef<((fromMs: number) => void) | null>(null);
  // Bars actually displayed (truncated during replay).
  const shownRef = useRef<readonly ChartBar[]>([]);
  const chartRef = useRef(chart);
  chartRef.current = chart;
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const theme = useStore(runtime.theme);
  const largeNumbers = useStore(runtime.largeNumbers);
  // Settings with every value resolved; re-read only when they change.
  const settingsKey = JSON.stringify(chart.settings ?? null);
  const settings = useMemo(
    () => resolveChartSettings(chart.settings),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `settingsKey` stands for `chart.settings`
    [settingsKey]
  );
  const dataWindow = useStore(runtime.dataWindow);
  const replayStates = useStore(runtime.replay);
  const {
    chart_id: chartId,
    instrument_id: instrumentId,
    timeframe,
    feed_mode: feedMode,
  } = chart;
  const replay: ReplayState | null = replayStates[chartId] ?? null;
  const replayRef = useRef(replay);
  replayRef.current = replay;
  // Session calendar of the instrument: the registry's `calendar` once
  // loaded, else the calendar implied by the id (24x7 for crypto).
  const calendarId = instrumentCalendarId(instrumentId, instrument);
  const calendar = useBarCalendar(runtime, calendarId);
  const calendarRef = useRef(calendar);
  calendarRef.current = calendar;
  const calendarIdRef = useRef(calendarId);
  calendarIdRef.current = calendarId;
  const rate = isRateInstrument(instrumentId);
  // Calendar-aware: a monthly cursor bar closes on the 1st of next month,
  // a session's last bar at the close.
  const atMs = replayAsOfMs(replay, timeframe, calendar);
  const atMsRef = useRef(atMs);
  atMsRef.current = atMs;
  const tickSize = instrument?.tick_size ?? null;
  // Instrument metadata usually arrives after the drawing controller is
  // built; the controller reads the tick size through this ref.
  const tickSizeRef = useRef(tickSize);
  tickSizeRef.current = tickSize;
  // Ladder markets (TWSE, TPEx) format the axis with the finest tick that can
  // apply within a 10% day band around the latest price.
  const reference = lastBar?.close ?? null;
  const axisTick = useMemo(() => {
    if (!instrument) return tickSize ?? '0.01';
    if (reference === null) return instrument.tick_size;
    return displayTickSize(instrument, reference * 0.9, reference * 1.1);
  }, [instrument, tickSize, reference]);

  // Mount the chart library lazily on the client.
  useEffect(() => {
    let disposed = false;
    let created: ChartPort | null = null;
    void import('@joseph/chart-core/lwc').then(({createLwcChartPort}) => {
      if (disposed || !hostRef.current) return;
      created = createLwcChartPort();
      created.mount(hostRef.current, themeFromCss(cssVar));
      runtime.charts.set(chartId, created);
      setPort(created);
    });
    return () => {
      disposed = true;
      if (created && runtime.charts.get(chartId) === created) {
        runtime.charts.delete(chartId);
      }
      created?.destroy();
      setPort(null);
    };
    // Theme changes remount so canvas colors follow the tokens.
  }, [theme, chartId, runtime]);

  // Instrument metadata (tick size for formatting and drawings).
  useEffect(() => {
    let alive = true;
    const {venue, venueMarketId} = parseInstrumentId(instrumentId);
    setInstrument(null);
    runtime.clients.market
      .listInstruments({venue, q: venueMarketId})
      .then(list => {
        if (alive) {
          setInstrument(
            list.instruments.find(i => i.instrument_id === instrumentId) ?? null
          );
        }
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [instrumentId, runtime]);

  // Look and price-scale behaviour from the chart settings and theme.
  const watermark = `${instrument?.display_symbol ?? parseInstrumentId(instrumentId).venueMarketId}, ${timeframe}`;
  useEffect(() => {
    if (!port) return;
    port.setAppearance(
      appearanceFor(
        chartRef.current.settings,
        themeFromCss(cssVar),
        theme,
        watermark
      )
    );
  }, [port, settingsKey, theme, watermark]);
  // Pane heights the user dragged, saved per chart.
  const paneShares = (
    workspace.panels as Record<string, unknown> | undefined
  )?.[PANE_SHARES_PANEL_KEY] as Record<string, unknown> | undefined;
  const savedShares = paneShares?.[chartId];
  const sharesKey = JSON.stringify(savedShares ?? null);
  useEffect(() => {
    if (!port) return;
    const shares: unknown = JSON.parse(sharesKey);
    if (
      Array.isArray(shares) &&
      shares.every(share => typeof share === 'number')
    ) {
      port.setPaneShares(shares);
    }
  }, [port, sharesKey]);

  // Series presentation. Yields are plotted in percent without volume.
  const timeZone = resolveTimeZone(settings.symbol.time_zone, calendar);
  useEffect(() => {
    port?.setSeries({
      instrumentId,
      timeframe,
      chartType: chart.chart_type,
      priceScale: chart.price_scale,
      tickSize: axisTick,
      showVolume: chart.show_volume && !rate,
      calendar,
      ...(rate ? {priceUnit: '%'} : {}),
      ...(timeZone ? {timeZone} : {}),
    });
  }, [
    port,
    instrumentId,
    timeframe,
    chart.chart_type,
    chart.price_scale,
    chart.show_volume,
    axisTick,
    calendar,
    rate,
    timeZone,
  ]);

  // A yield opens as a line chart; leaving it restores candles if the line
  // was chosen automatically.
  const autoLine = useRef<string | null>(null);
  const marketType = instrument?.key.market_type ?? null;
  useEffect(() => {
    if (marketType === null) return;
    const type = chartRef.current.chart_type;
    if (marketType === 'rate' && type !== 'line' && type !== 'area') {
      autoLine.current = instrumentId;
      runtime.dispatch({type: 'setChartType', chartId, chartType: 'line'});
    } else if (marketType !== 'rate' && autoLine.current !== null) {
      autoLine.current = null;
      if (type === 'line') {
        runtime.dispatch({type: 'setChartType', chartId, chartType: 'candles'});
      }
    }
  }, [marketType, instrumentId, chartId, runtime]);

  // Better session data (engine list loaded) changes bar boundaries of
  // engine-backed drawings and the off-data axis: rebuild and repaint.
  useEffect(() => {
    runtime.drawing.series.get(chartId)?.reconcile();
    port?.invalidate();
  }, [calendar, port, runtime, chartId]);

  // History and stream. A backend failure never falls back to synthetic
  // data; a recently viewed series redraws at once from the cache.
  const {status, priceAdjustment, barCount, setLoadAttempt} = useCandleHistory({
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
  });

  // Staleness clock (also drives the bar countdown and market status).
  useEffect(() => {
    const timer = setInterval(() => void setNow(Date.now()), 1000);
    return () => void clearInterval(timer);
  }, []);
  const ageMs = status.lastUpdateMs === null ? 0 : now - status.lastUpdateMs;
  const effectiveState = chartFeedState({
    feedState: status.feedState,
    calendar,
    nowMs: now,
    lastUpdateMs: status.lastUpdateMs,
    ready: status.phase === 'ready',
    replaying: replay !== null,
  });
  useEffect(() => {
    runtime.feedStates.update(states =>
      states[chartId] === effectiveState
        ? states
        : {...states, [chartId]: effectiveState}
    );
  }, [runtime, chartId, effectiveState]);
  useEffect(
    () => () =>
      void runtime.feedStates.update(states => {
        const {[chartId]: _removed, ...rest} = states;
        return rest;
      }),
    [runtime, chartId]
  );
  // The Layers menu names the zone session breaks are drawn in.
  useEffect(() => {
    runtime.chartCalendars.update(calendars =>
      calendars[chartId] === calendarId
        ? calendars
        : {...calendars, [chartId]: calendarId}
    );
  }, [runtime, chartId, calendarId]);
  useEffect(
    () => () =>
      void runtime.chartCalendars.update(calendars => {
        const {[chartId]: _removed, ...rest} = calendars;
        return rest;
      }),
    [runtime, chartId]
  );

  // Drawings for this exact instrument.
  const measure = useDrawingController({
    atMsRef,
    calendarRef,
    chartId,
    instrumentId,
    port,
    runtime,
    shownRef,
    timeframe,
    tickSizeRef,
  });

  // Feature overlay layers, shown when their provider marks them visible.
  const showOrders = settings.trading.orders;
  const showPositions = settings.trading.positions;
  useFeatureLayers({
    atMs,
    chartId,
    instrumentId,
    port,
    runtime,
    showOrders,
    showPositions,
    timeframe,
  });

  // Crosshair sync, hover OHLC, context menu and overlay drags.
  useChartInteractions({
    barsRef,
    calendarIdRef,
    chartId,
    chartRef,
    instrumentId,
    loadEarlierRef,
    onMenu,
    port,
    replayRef,
    runtime,
    setHover,
    timeframe,
  });

  // Viewport sync from other charts.
  const range = chart.visible_range;
  useEffect(() => {
    if (!port || !range || !workspace.sync.viewport) return;
    const current = port.serialize().visibleRange;
    if (
      current &&
      Math.abs(current.fromMs - range.from_ms) < 1000 &&
      Math.abs(current.toMs - range.to_ms) < 1000
    ) {
      return;
    }
    port.setVisibleRange({fromMs: range.from_ms, toMs: range.to_ms});
  }, [port, range, workspace.sync.viewport]);

  // Replay: show bars up to the cursor; restore everything on exit.
  const replayCursor = replay?.cursorMs ?? null;
  const replaying = replay !== null;
  useEffect(() => {
    if (!port || status.phase !== 'ready') return;
    const all = barsRef.current;
    const shownBars = replayVisibleBars(all, replayRef.current);
    if (shownBars === shownRef.current && !replaying) return;
    shownRef.current = shownBars;
    port.setBars(shownBars);
    setLastBar(shownBars.at(-1) ?? null);
    port.invalidate();
  }, [port, replayCursor, replaying, status.phase]);
  const replayPhase = replay?.phase ?? null;
  const replaySpeed = replay?.speed ?? 1;
  const updateReplay = useCallback(
    (change: (state: ReplayState) => ReplayState) =>
      void runtime.replay.update(all => {
        const current = all[chartId];
        return current ? {...all, [chartId]: change(current)} : all;
      }),
    [runtime, chartId]
  );
  useEffect(() => {
    if (replayPhase !== 'playing') return;
    const timer = setInterval(() => {
      const times = barsRef.current.map(bar => bar.timeMs);
      updateReplay(state => stepReplay(state, times, 1));
    }, 1000 / replaySpeed);
    return () => void clearInterval(timer);
  }, [replayPhase, replaySpeed, updateReplay]);
  // Leaving the instrument or timeframe ends replay on this chart.
  useEffect(
    () => () =>
      void runtime.replay.update(all => {
        const {[chartId]: _ended, ...rest} = all;
        return rest;
      }),
    [runtime, chartId, instrumentId, timeframe]
  );

  const symbolOf = useCallback(
    (id: string) => parseInstrumentId(id).venueMarketId,
    []
  );
  const studyErrors = useStudyRuns(
    port,
    chart,
    runtime,
    shownRef.current.filter(bar => bar.final).at(-1)?.timeMs ?? null,
    atMs,
    barCount
  );
  useStrategyPreview(port, chart, runtime);
  useExecutionMarks(port, chart, runtime, atMs);
  const studyResults = useStore(pythonState(runtime).results);
  const catalog = useStudyCatalog();
  const compare = useCompare(port, chart, runtime, symbolOf);
  useSessionSeparators(
    port,
    chart.session_separators === true,
    shownRef,
    timeframe,
    sessionBreakTimeZone(calendarId)
  );
  // Between sessions the status badge shows the next open instead.
  const countdown = barCountdown(timeframe, now, calendar);
  const countdownText =
    !replay &&
    status.phase === 'ready' &&
    countdown.kind === 'closes' &&
    settings.scales.labels.countdown
      ? formatCountdown(countdown.ms)
      : null;
  useEffect(() => {
    port?.setCountdown(countdownText);
  }, [port, countdownText]);
  useScaleLabels(
    port,
    runtime,
    instrumentId,
    timeframe,
    calendar,
    settings.scales.labels,
    shownRef,
    lastBar,
    settings.symbol.precision ?? Math.min(10, decimalsOf(axisTick)),
    !replay
  );
  const numberStyle = largeNumberStyle(
    largeNumbers,
    instrument ? marketGroupOf(instrument) : null
  );
  const statusLine = settings.status_line;
  const access = venueAccess(
    useVenueCapabilities(runtime, parseInstrumentId(instrumentId).venue)
  );
  const market =
    instrument?.listing_exchange ??
    (isExchangeCalendar(calendarId) ? EXCHANGE_HOURS[calendarId].market : '');

  const shown = hover ?? lastBar;
  const {venueMarketId} = parseInstrumentId(instrumentId);
  // The canvas is pixels, so its caption carries the chart state to screen
  // readers: the same symbol and timeframe the pane region is labelled
  // with, plus the finality of the latest displayed bar.
  const canvasCaption = chartCanvasCaption(
    instrument?.display_symbol ?? venueMarketId,
    timeframe,
    lastBar
  );
  const shownBars = shownRef.current;
  const shownIndex = shown
    ? shownBars.findIndex(bar => bar.timeMs === shown.timeMs)
    : -1;
  const previousClose =
    shownIndex > 0 ? (shownBars[shownIndex - 1]?.close ?? null) : null;
  return (
    <section
      className={`pane ${active ? 'pane--active' : ''}`}
      aria-label={t('Chart {{symbol}} {{timeframe}}', {
        symbol: instrument?.display_symbol ?? venueMarketId,
        timeframe,
      })}
      data-testid={`chart-pane-${chartId}`}
      data-active={active}
      onPointerDownCapture={() => {
        if (!active) runtime.dispatch({type: 'setActiveChart', chartId});
      }}
    >
      <ProvenanceRibbon state={effectiveState} />
      <ChartPaneHeader
        access={access}
        ageMs={ageMs}
        calendar={calendar}
        chart={chart}
        chartId={chartId}
        compare={compare}
        countdown={countdown}
        effectiveState={effectiveState}
        headerActions={headerActions}
        instrument={instrument}
        instrumentId={instrumentId}
        market={market}
        now={now}
        numberStyle={numberStyle}
        priceAdjustment={priceAdjustment}
        previousClose={previousClose}
        rate={rate}
        replay={replay}
        runtime={runtime}
        shown={shown}
        status={status}
        statusLine={statusLine}
        symbolOf={symbolOf}
        timeframe={timeframe}
      />
      <div
        className="pane__canvas"
        ref={hostRef}
        data-testid="chart-canvas"
        role="img"
        aria-label={canvasCaption}
        data-replay={replay?.phase ?? 'off'}
        data-time-zone={settings.symbol.time_zone}
      />
      {status.phase === 'ready' && !replay && (
        <ScaleButtons chart={chart} settings={settings} />
      )}
      {measure && (
        <p
          className="pane__measure j-tabular"
          role="status"
          data-testid="measure-readout"
          data-direction={measure.up ? 'up' : 'down'}
        >
          {measureLines(measure, tickSize).join(' · ')}
        </p>
      )}
      {settings.status_line.indicator_titles && (
        <StudyLegend
          chart={chart}
          errors={studyErrors}
          barMs={hover?.timeMs ?? null}
          statusLine={settings.status_line}
          scaleLeft={settings.scales.placement === 'left'}
        />
      )}
      <ScriptTooltip port={port} host={hostRef} />
      <PriceScalePlus
        port={port}
        host={hostRef}
        runtime={runtime}
        chartId={chartId}
        instrumentId={instrumentId}
        timeframe={timeframe}
        replay={Boolean(replay)}
      />
      {dataWindow && status.phase === 'ready' && (
        <ChartDataWindow
          runtime={runtime}
          chartId={chartId}
          atMs={atMs}
          bar={shown}
          timeframe={timeframe}
          calendar={calendar}
          instrument={instrument}
          previousClose={previousClose}
          tickSize={tickSize}
          studyRows={
            shown
              ? studyDataRows(
                  chart,
                  studyResults,
                  shown.timeMs,
                  id => {
                    const study = chart.studies.find(s => s.study_id === id);
                    return study ? studyName(catalog, study) : id;
                  },
                  atMs,
                  instrument
                    ? value => formatVolume(value, instrument, numberStyle)
                    : undefined
                )
              : []
          }
          compare={compare}
          label={symbolOf}
        />
      )}
      {active && <DrawingStyleBar chartId={chartId} />}
      {replay && (
        <ReplayBar
          state={replay}
          shown={replay.cursorMs === null ? barCount : shownBars.length}
          total={barCount}
          atEnd={replayAtEnd(
            replay,
            barsRef.current.map(bar => bar.timeMs)
          )}
          onStep={step =>
            void updateReplay(state =>
              stepReplay(
                state,
                barsRef.current.map(bar => bar.timeMs),
                step
              )
            )
          }
          onPlayPause={() =>
            void updateReplay(state => ({
              ...state,
              phase: state.phase === 'playing' ? 'paused' : 'playing',
            }))
          }
          onSpeed={() => void updateReplay(nextReplaySpeed)}
          onStartDefault={() =>
            void updateReplay(state =>
              chooseReplayStart(
                state,
                barsRef.current.map(bar => bar.timeMs),
                null
              )
            )
          }
          onExit={() =>
            void runtime.replay.update(all => {
              const {[chartId]: _ended, ...rest} = all;
              return rest;
            })
          }
        />
      )}
      <ChartPaneOverlays
        ageMs={ageMs}
        effectiveState={effectiveState}
        setLoadAttempt={setLoadAttempt}
        status={status}
        timeframe={timeframe}
        venueMarketId={venueMarketId}
      />
    </section>
  );
}
