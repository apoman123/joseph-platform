/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart studies: one system for built-in, plugin and owned
 * Python scripts. Every visible study of a chart is run by the engine (or
 * the DEMO evaluator) in batches over the chart's candles once the chart
 * has loaded them, refreshed every few seconds while live, and drawn
 * through the Python painter: overlay studies on the price pane, the
 * others in their own study pane. The TradingView-style legend lists each
 * study with its inputs and settings, source, visibility and remove
 * controls.
 */

'use client';
import type {CanvasLayer, ChartPort, StudyPoint} from '@joseph/chart-core';
import type {
  CatalogScript,
  ChartState,
  ScriptBatchRun,
  ScriptDiagnostic,
  ScriptResult,
} from '@joseph/contracts';
import type {StudyAlertRequest} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {shownOnInterval, type StudyState} from '@joseph/terminal-shell';
import {
  Bell,
  Braces,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Ellipsis,
  Eye,
  EyeOff,
  Settings2,
  X,
} from 'lucide-react';
import {useEffect, useRef, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {
  hasBackground,
  hasForcedOutputs,
  pythonCanvas,
  type ScriptHit,
} from './python-painter';
import {drawsPlot} from './script-plots';
import {scriptHits} from './script-tooltip';
import {PINE_LOGS_PANEL} from './pine-logs';
import {isRuntimeError, studyIssues, type StudyIssue} from './study-issues';
import {editPython, pythonState} from './python-state';
import {useStore} from './react-bindings';
import {
  runFieldsOf,
  type StrategyRunFields,
} from '../features/strategy/strategy-properties';
import {ScriptDialog} from './script-dialog';
import {useRuntime} from './runtime-context';
import styles from './script-ui.module.css';
import {statusValues, styledResult} from './study-look';
import {
  aliasedStudy,
  catalogEntry,
  isLegacyPlaceholder,
  legacyPluginEntry,
  studyAliases,
  studyCatalog,
  studyName,
  useStudyCatalog,
} from './study-catalog';

/** Refresh interval of live indicator studies (5 s). */
const LIVE_REFRESH_MS = 5000;

/**
 * Bars a study run reads when the chart has loaded fewer (studies get warm
 * history); runs read the chart's loaded bars, at most the engine's limit,
 * so they reuse candles the engine already serves the chart.
 */
export const STUDY_BARS = 500;

/** Most bars one study run reads (the engine's run limit). */
export const MAX_STUDY_BARS = 5000;

/** Most studies per batched run (the engine's batch limit). */
const BATCH_SIZE = 16;

/** Fields of drawings that hold prices (study pane ranges). */
const PRICE_FIELDS = [
  'price',
  'from_price',
  'to_price',
  'lower',
  'upper',
  'open',
  'high',
  'low',
  'close',
] as const;

/** What a study run depends on; its style only affects drawing. */
type RunRow = Pick<
  StudyState,
  'study_id' | 'script_id' | 'version' | 'kind' | 'name' | 'inputs'
> & {
  /** A strategy study's Strategy Properties and backtest range. */
  run?: StrategyRunFields;
};

/**
 * Returns the results-store key of a study.
 * @param chartId Chart id.
 * @param studyId Study id.
 * @return `<chart id>:<study id>`.
 */
export function studyKey(chartId: string, studyId: string): string {
  return `${chartId}:${studyId}`;
}

/**
 * Cuts a result to the bars before a replay cursor.
 * @param result Script result.
 * @param atMs Replay time, or null when live.
 * @return The result as of the cursor: later plot points and drawings that
 *     start later are dropped.
 */
export function resultAsOf(
  result: ScriptResult,
  atMs: number | null
): ScriptResult {
  if (atMs === null) return result;
  const before = (value: unknown) => typeof value !== 'number' || value < atMs;
  return {
    ...result,
    plots: result.plots.map(plot => ({
      ...plot,
      points: plot.points.filter(point => point.time_ms < atMs),
    })),
    visuals: (result.visuals ?? []).filter(
      visual => before(visual.data.from_ms) && before(visual.data.time_ms)
    ),
    bar_visuals: (result.bar_visuals ?? []).filter(visual =>
      before(visual.data.time_ms)
    ),
    alerts: (result.alerts ?? []).filter(alert => alert.time_ms < atMs),
    fills: result.fills.filter(fill => fill.time_ms < atMs),
  };
}

/**
 * Finds the plot a study pane draws natively: the first drawn histogram of
 * a Python study (Pine plots keep their own colors, so the canvas paints
 * them all).
 * @param result Script result.
 * @return Plot name, or null when every plot is painted on the canvas.
 */
function nativePlot(result: ScriptResult): string | null {
  const plot = result.plots.find(item =>
    drawsPlot(result.plot_styles?.[item.name] ?? {})
  );
  if (!plot) return null;
  const style = result.plot_styles?.[plot.name] ?? {};
  if (typeof style.pine_style === 'string') return null;
  return style.style === 'histogram' || style.style === 'columns'
    ? plot.name
    : null;
}

/** Visual kinds whose prices bound a study pane's value range. */
const RANGE_KINDS = new Set([
  'hline',
  'line',
  'box',
  'label',
  'polyline',
  'candle',
  'bar',
]);

/**
 * Computes the value range of a study pane from its drawn plots, levels,
 * candles and drawings (not from outputs it puts on the price pane, nor
 * from shapes, which sit at the chart's bar prices).
 * @param result Script result.
 * @return Finite bounds, widened when flat.
 */
export function paneRange(result: ScriptResult): {min: number; max: number} {
  let min = Infinity;
  let max = -Infinity;
  const add = (value: unknown) => {
    if (typeof value === 'number' && Number.isFinite(value)) {
      min = Math.min(min, value);
      max = Math.max(max, value);
    }
  };
  for (const plot of result.plots) {
    const style = result.plot_styles?.[plot.name] ?? {};
    if (!drawsPlot(style) || style.force_overlay === true) continue;
    for (const point of plot.points) {
      add(point.value);
    }
  }
  for (const visual of [
    ...(result.visuals ?? []),
    ...(result.bar_visuals ?? []),
  ]) {
    if (!RANGE_KINDS.has(visual.kind) || visual.data.force_overlay === true) {
      continue;
    }
    if (visual.kind === 'hline' && visual.data.hidden === true) continue;
    for (const field of PRICE_FIELDS) {
      add(visual.data[field]);
    }
    if (visual.kind === 'polyline' && Array.isArray(visual.data.points)) {
      for (const point of visual.data.points as unknown[]) {
        if (Array.isArray(point)) add(point[1]);
      }
    }
  }
  if (min === Infinity) return {min: 0, max: 1};
  return min === max ? {min: min - 1, max: max + 1} : {min, max};
}

/** What one study put on a chart. */
export interface StudyDrawing {
  /** Canvas layers by id, with their disposers. */
  layers: Map<string, () => void>;
  /** Study pane id, or null for a study on the price pane. */
  pane: string | null;
}

/**
 * Removes what a study put on a chart and its next drawing does not
 * replace. Layers and panes keep their ids, so a repaint replaces them in
 * place: no flicker, and the pane keeps its size.
 * @param port Chart.
 * @param previous The study's earlier drawing.
 * @param next Its new drawing, or null to remove everything.
 */
export function retire(
  port: ChartPort,
  previous: StudyDrawing | undefined,
  next: StudyDrawing | null
): void {
  if (!previous) return;
  for (const [layerId, dispose] of previous.layers) {
    if (!next?.layers.has(layerId)) {
      dispose();
      scriptHits(port).delete(layerId);
    }
  }
  if (previous.pane && previous.pane !== next?.pane) {
    port.removeStudyPane(previous.pane);
  }
}

/**
 * Draws one study result on a chart.
 * @param port Chart renderer.
 * @param id Layer or pane id.
 * @param title Pane title.
 * @param raw Result as of the replay cursor.
 * @param study The study, whose colors and style apply.
 * @return What was added; layers keep their ids between repaints.
 */
export function renderStudy(
  port: ChartPort,
  id: string,
  title: string,
  raw: ScriptResult,
  study: Pick<StudyState, 'colors' | 'style'>
): StudyDrawing {
  const result = styledResult(raw, study);
  const colors = study.colors as Record<string, string>;
  const labels = {
    show: study.style.scale_labels,
    precision: study.style.precision,
  };
  const hits = scriptHits(port);
  const layers = new Map<string, () => void>();
  const add = (layer: CanvasLayer) =>
    void layers.set(layer.id, port.addCanvasLayer(layer));
  const report = (layerId: string) => (found: readonly ScriptHit[]) =>
    void hits.set(layerId, found);
  const background = hasBackground(result);
  if (result.overlay) {
    add({
      ...pythonCanvas(id, result, colors, null, labels, {
        background: false,
        onHits: report(id),
      }),
      extent: (fromMs, toMs) => plotExtent(result, fromMs, toMs),
    });
    if (background) {
      add(
        pythonCanvas(`${id}:bg`, result, colors, null, labels, {
          background: true,
        })
      );
    }
    return {layers, pane: null};
  }
  const native = nativePlot(result);
  const first =
    result.plots.find(plot => plot.name === native) ??
    result.plots.find(plot => {
      const style = result.plot_styles?.[plot.name] ?? {};
      return drawsPlot(style) && style.force_overlay !== true;
    });
  const points: StudyPoint[] = (first?.points ?? []).flatMap(point =>
    point.value === null
      ? []
      : [
          {
            timeMs: point.time_ms,
            value: point.value,
            ...(native
              ? {
                  tone: point.value >= 0 ? ('bid' as const) : ('ask' as const),
                  opacity: (point.color ?? '').length === 9 ? 0.4 : 0.75,
                }
              : {}),
          },
        ]
  );
  const precision = study.style.precision ?? result.pine?.precision ?? null;
  port.setStudyPane({
    id,
    title,
    style: native ? 'histogram' : 'line',
    points,
    caption: result.data_source,
    range: paneRange(result),
    ...(precision !== null ? {precision} : {}),
    canvas: pythonCanvas(id, result, colors, native, labels, {
      part: 'pane',
      background: false,
    }),
    ...(background
      ? {
          background: pythonCanvas(`${id}:bg`, result, colors, null, labels, {
            part: 'pane',
            background: true,
          }),
        }
      : {}),
  });
  if (hasForcedOutputs(result)) {
    add(
      pythonCanvas(`${id}:forced`, result, colors, null, labels, {
        part: 'forced',
        background: false,
        onHits: report(`${id}:forced`),
      })
    );
    if (background) {
      add(
        pythonCanvas(`${id}:forced:bg`, result, colors, null, labels, {
          part: 'forced',
          background: true,
        })
      );
    }
  }
  if (result.fills.length) {
    add(
      pythonCanvas(
        `${id}:fills`,
        {...result, overlay: true, plots: [], visuals: [], bar_visuals: []},
        colors
      )
    );
  }
  return {layers, pane: id};
}

/**
 * Returns the range of the painted plot values between two times, so the
 * price scale can fit a study on the price pane.
 * @param result Styled result.
 * @param fromMs First time (UTC ms).
 * @param toMs Last time (UTC ms).
 * @return Lowest and highest value, or null when none is painted there.
 */
export function plotExtent(
  result: ScriptResult,
  fromMs: number,
  toMs: number
): {min: number; max: number} | null {
  let min = Number.POSITIVE_INFINITY;
  let max = Number.NEGATIVE_INFINITY;
  for (const plot of result.plots) {
    if (!drawsPlot(result.plot_styles?.[plot.name] ?? {})) continue;
    for (const point of plot.points) {
      if (point.time_ms < fromMs || point.time_ms > toMs) continue;
      if (point.value === null || !Number.isFinite(point.value)) continue;
      min = Math.min(min, point.value);
      max = Math.max(max, point.value);
    }
  }
  return Number.isFinite(min) && Number.isFinite(max) ? {min, max} : null;
}

/**
 * Runs and draws the visible studies of a chart. Runs start once the chart
 * has its first closed bar, are batched per role and re-run when a bar
 * closes, the studies change and, for indicators, every few seconds while
 * live. Refreshes wait for the previous run to finish, including after
 * changes to the study list. A study keeps its last drawing until its next
 * result arrives; drawing failures are reported only for that study.
 * @param port Mounted chart renderer, or null before mount.
 * @param chart Chart state (instrument, timeframe and studies).
 * @param runtime Terminal runtime.
 * @param closedBarMs Latest confirmed bar, or null while loading.
 * @param atMs Replay cursor, or null when live.
 * @param loadedBars Bars the chart has loaded; runs read as many.
 * @return Errors by study id.
 */
export function useStudyRuns(
  port: ChartPort | null,
  chart: ChartState,
  runtime: TerminalRuntime,
  closedBarMs: number | null,
  atMs: number | null = null,
  loadedBars = STUDY_BARS
): Readonly<Record<string, string>> {
  const state = pythonState(runtime);
  const [errors, setErrors] = useState<Readonly<Record<string, string>>>({});
  const [liveTick, setLiveTick] = useState(0);
  const drawn = useRef(new Map<string, StudyDrawing>());
  const pending = useRef<Promise<void[]> | null>(null);
  const {chart_id: chartId, instrument_id: instrumentId, timeframe} = chart;
  // Studies hidden on this interval are neither run nor drawn.
  const rows: RunRow[] = chart.studies
    .filter(study => study.visible && shownOnInterval(study.style, timeframe))
    .map(study => ({
      study_id: study.study_id,
      script_id: study.script_id,
      version: study.version,
      kind: study.kind,
      name: study.name,
      inputs: study.inputs,
      ...(study.kind === 'strategy' ? {run: runFieldsOf(study.strategy)} : {}),
    }));
  // Runs depend on what is computed; styles only repaint the last result.
  const fingerprint = JSON.stringify(rows);
  const look = JSON.stringify(
    chart.studies.map(study => [study.study_id, study.colors, study.style])
  );
  const latest = useRef(new Map<string, StudyState>());
  latest.current = new Map(chart.studies.map(study => [study.study_id, study]));
  const live = atMs === null && rows.some(row => row.kind === 'indicator');
  const limit = Math.min(MAX_STUDY_BARS, Math.max(STUDY_BARS, loadedBars));
  const catalog = useStore(studyCatalog(runtime));
  const aliases = useStore(studyAliases(runtime));
  // Migrated plugin layers become the installed plugin script with the same
  // ID once the catalog is known, and studies of retired catalog ids the
  // script that replaced them; both keep the study id.
  useEffect(() => {
    if (!catalog) return;
    for (const study of chart.studies) {
      const entry = legacyPluginEntry(catalog, study);
      if (entry) {
        runtime.dispatch({
          type: 'addStudy',
          chartId,
          study: {
            ...study,
            script_id: entry.script_id,
            name: entry.short_title,
          },
        });
        continue;
      }
      const aliased = aliasedStudy(catalog, aliases, study);
      if (aliased) {
        runtime.dispatch({type: 'addStudy', chartId, study: aliased});
      }
    }
  }, [catalog, aliases, chart.studies, chartId, runtime]);
  // A style change repaints the drawn studies from their last results.
  useEffect(() => {
    if (!port) return;
    const results = state.results.get();
    for (const [studyId, previous] of drawn.current) {
      const study = latest.current.get(studyId);
      const result = results[studyKey(chartId, studyId)];
      if (!study || !result) continue;
      const next = renderStudy(
        port,
        `study:${chartId}:${studyId}`,
        study.name,
        resultAsOf(result, atMs),
        study
      );
      retire(port, previous, next);
      drawn.current.set(studyId, next);
    }
    port.invalidate();
  }, [look, port, chartId, state, atMs]);
  // Drawings of studies that are gone or hidden are removed at once.
  useEffect(() => {
    const wanted = new Set(
      (JSON.parse(fingerprint) as RunRow[]).map(row => row.study_id)
    );
    for (const [id, previous] of drawn.current) {
      if (!wanted.has(id)) {
        if (port) retire(port, previous, null);
        drawn.current.delete(id);
      }
    }
    port?.invalidate();
  }, [port, fingerprint]);
  useEffect(
    () => () => {
      for (const previous of drawn.current.values()) {
        if (port) retire(port, previous, null);
      }
      drawn.current.clear();
    },
    [port, chartId, instrumentId, timeframe]
  );
  useEffect(() => {
    if (!port || closedBarMs === null) return;
    const failures: Record<string, string> = {};
    const studies = (JSON.parse(fingerprint) as RunRow[]).filter(row => {
      if (!isLegacyPlaceholder(row)) return true;
      failures[row.study_id] = translate(
        'Plugin script "{{name}}" is not installed on the market engine',
        'shell',
        {name: row.name}
      );
      return false;
    });
    if (studies.length === 0) {
      setErrors({...failures});
      return;
    }
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const windowFrom = port.serialize().visibleRange?.fromMs;
    const groups: RunRow[][] = [];
    for (const includeOpen of [true, false]) {
      const group = studies.filter(
        row => (row.kind === 'indicator') === includeOpen
      );
      // A batch shares its strategy properties and range, so strategies
      // with different ones run in separate batches.
      const keys = new Set(group.map(row => JSON.stringify(row.run ?? {})));
      for (const key of keys) {
        const same = group.filter(row => JSON.stringify(row.run ?? {}) === key);
        for (let start = 0; start < same.length; start += BATCH_SIZE) {
          groups.push(same.slice(start, start + BATCH_SIZE));
        }
      }
    }
    const issues = studyIssues(runtime);
    const fail = (
      row: RunRow,
      message: string,
      diagnostics: readonly ScriptDiagnostic[]
    ) =>
      void issues.update(all => ({
        ...all,
        [studyKey(chartId, row.study_id)]: {
          chartId,
          studyId: row.study_id,
          message,
          diagnostics,
          atMs: Date.now(),
        },
      }));
    const apply = (row: RunRow, result: ScriptResult) => {
      state.results.update(all => ({
        ...all,
        [studyKey(chartId, row.study_id)]: result,
      }));
      if (issues.get()[studyKey(chartId, row.study_id)]) {
        issues.update(all => {
          const {[studyKey(chartId, row.study_id)]: _fixed, ...rest} = all;
          return rest;
        });
      }
      const study = latest.current.get(row.study_id);
      if (!study) return;
      // The new drawing replaces the old one in place before the next
      // frame, so a streamed forming bar repaints without flicker.
      const next = renderStudy(
        port,
        `study:${chartId}:${row.study_id}`,
        study.name,
        resultAsOf(result, atMs),
        study
      );
      retire(port, drawn.current.get(row.study_id), next);
      drawn.current.set(row.study_id, next);
    };
    const run = async (group: RunRow[]) => {
      const body: ScriptBatchRun = {
        instrument_id: instrumentId,
        tf: timeframe,
        limit,
        include_open: group[0]?.kind === 'indicator',
        ...(windowFrom !== undefined ? {window_from_ms: windowFrom} : {}),
        ...(group[0]?.run ?? {}),
        // Groups hold at most BATCH_SIZE studies, the contract's bound.
        runs: group.map(row => ({
          script_id: row.script_id,
          ...(row.version > 0 ? {version: row.version} : {}),
          inputs: row.inputs,
        })) as unknown as ScriptBatchRun['runs'],
      };
      const completed = new Set<number>();
      const receive: NonNullable<
        Parameters<typeof runtime.clients.studies.runBatch>[1]
      > = (entry, index) => {
        if (disposed || completed.has(index)) return;
        const row = group[index];
        if (!row) return;
        completed.add(index);
        try {
          if (entry.result) apply(row, entry.result);
          else {
            const message = entry.error ?? translate('Study failed');
            failures[row.study_id] = message;
            fail(row, message, entry.diagnostics ?? []);
          }
        } catch (failure) {
          failures[row.study_id] =
            failure instanceof Error
              ? failure.message
              : translate('Study failed');
        }
        setErrors({...failures});
        port.invalidate();
      };
      try {
        const answer = await runtime.clients.studies.runBatch(body, receive);
        if (disposed) return;
        answer.results.forEach(receive);
      } catch (failure) {
        if (disposed) return;
        for (const [index, row] of group.entries()) {
          if (completed.has(index)) continue;
          failures[row.study_id] =
            failure instanceof Error
              ? failure.message
              : translate('Study failed');
        }
      }
    };
    // Changes supersede queued work; an in-flight request finishes before
    // the newest selection runs, so slow Docker batches cannot pile up.
    const refresh = async () => {
      await pending.current;
      if (disposed) return;
      pending.current = Promise.all(groups.map(run));
      await pending.current;
      if (disposed) return;
      setErrors({...failures});
      port.invalidate();
      if (live) {
        timer = setTimeout(
          () => void setLiveTick(value => value + 1),
          LIVE_REFRESH_MS
        );
      }
    };
    void refresh();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [
    port,
    chartId,
    instrumentId,
    timeframe,
    runtime,
    state,
    fingerprint,
    closedBarMs,
    liveTick,
    live,
    atMs,
    limit,
  ]);
  return errors;
}

/**
 * Shows why a study failed under its legend row. A script runtime error
 * (Pine `runtime.error()` or a failed built-in) is marked as such, with
 * its source line and a button opening the Pine Logs panel.
 * @param props Study name, error text, the recorded failure, a test id and
 *     the action opening the logs.
 * @return Alert row.
 */
function LegendError({
  name,
  error,
  issue,
  testId,
  onLogs,
}: {
  name: string;
  error: string;
  issue: StudyIssue | undefined;
  testId: string;
  onLogs: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const runtimeError = issue !== undefined && isRuntimeError(issue);
  const where = issue?.diagnostics.find(item => item.line > 0);
  return (
    <div
      className={`${styles.legendRow} ${styles.legendError}`}
      role="alert"
      data-testid={testId}
      data-runtime-error={runtimeError}
    >
      <span>
        <CircleAlert size={13} aria-hidden="true" />{' '}
        {runtimeError
          ? where
            ? t('{{name}}: runtime error at line {{line}}: {{message}}', {
                name,
                line: where.line,
                message: where.message ?? error,
              })
            : t('{{name}}: runtime error: {{message}}', {name, message: error})
          : `${name}: ${error}`}
      </span>
      {runtimeError && (
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          onClick={onLogs}
        >
          {t('Logs')}
        </button>
      )}
    </div>
  );
}

/**
 * Summarizes a study's non-style inputs like TradingView's legend.
 * @param study Chart study.
 * @param entry Catalog entry, when the study runs a catalog script.
 * @return Space-separated input values, e.g. `20 close 0`.
 */
export function inputsSummary(
  study: StudyState,
  entry: CatalogScript | undefined
): string {
  const values: Record<string, unknown> = {
    ...Object.fromEntries(
      Object.entries(entry?.inputs ?? {}).map(([key, spec]) => [
        key,
        spec?.default,
      ])
    ),
    ...(study.inputs as Record<string, unknown>),
  };
  return Object.entries(values)
    .filter(([key, value]) => {
      const spec = entry?.inputs[key];
      if (spec?.group === 'Style') return false;
      if (typeof value === 'number') return !(key.endsWith('_ms') && !value);
      return typeof value === 'string' && !value.startsWith('#');
    })
    .map(([, value]) => String(value))
    .join(' ');
}

/** Legend rows shown before the rest fold into "N more". */
export const MAX_LEGEND_ROWS = 6;

/** Workspace panel key holding the folded legends by chart id. */
export const LEGEND_PANEL_KEY = 'shell.legend';

/** Side panel id of the object tree. */
export const OBJECT_TREE_PANEL = 'shell.object-tree';

/**
 * Opens the object tree side panel.
 * @param runtime Runtime.
 */
export function openObjectTree(runtime: TerminalRuntime): void {
  void runtime.commands
    .execute('shell.showPanel', {slot: 'side-panel', id: OBJECT_TREE_PANEL})
    .catch(() => undefined);
}

/**
 * Returns whether a chart's legend is folded.
 * @param panels Workspace panel state.
 * @param chartId Chart.
 * @return True when the indicator rows are folded.
 */
export function legendCollapsed(panels: unknown, chartId: string): boolean {
  const saved = (panels as Record<string, unknown> | undefined)?.[
    LEGEND_PANEL_KEY
  ] as Record<string, unknown> | undefined;
  return saved?.[chartId] === true;
}

/**
 * Describes a study on a chart as an alert condition: its script pinned
 * with the inputs it runs with, the plots of its latest run and its
 * declared Pine `alertcondition()` titles.
 * @param chart Chart showing the study.
 * @param study Study.
 * @param name Display name.
 * @param result Latest run, if any.
 * @return Request for the alerts feature.
 */
export function studyAlertRequest(
  chart: ChartState,
  study: StudyState,
  name: string,
  result: ScriptResult | undefined
): StudyAlertRequest {
  return {
    chartId: chart.chart_id,
    instrumentId: chart.instrument_id,
    timeframe: chart.timeframe,
    name,
    scriptId: study.script_id,
    version: study.version,
    inputs: {...(study.inputs as Record<string, unknown>)},
    plots: (result?.plots ?? []).map(plot => plot.name),
    alertconditions: (result?.pine?.alertconditions ?? []).map(a => a.title),
    pine: result?.pine != null,
  };
}

/**
 * Displays the chart's studies at its top left with settings, source,
 * visibility and remove controls.
 * Each row shows the study's inputs and plot values (the status line) as
 * its style allows: values of the bar under the crosshair, else of the
 * latest bar.
 * @param props Current chart, study errors by study id, the bar under the
 *     crosshair (null for the latest bar), the status-line switches and
 *     whether the price scale is on the left (the legend then starts right
 *     of it).
 * @return Legend rows and the source dialog.
 */
export function StudyLegend({
  chart,
  errors,
  barMs = null,
  statusLine = {indicator_inputs: true, indicator_values: true},
  scaleLeft = false,
}: {
  chart: ChartState;
  errors: Readonly<Record<string, string>>;
  barMs?: number | null;
  statusLine?: {indicator_inputs: boolean; indicator_values: boolean};
  scaleLeft?: boolean;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const collapsed = legendCollapsed(workspace.panels, chart.chart_id);
  const [moreFor, setMoreFor] = useState<string | null>(null);
  const catalog = useStudyCatalog();
  const results = useStore(pythonState(runtime).results);
  const issues = useStore(studyIssues(runtime));
  const drawingTool = useStore(runtime.drawing.activeTool);
  const [source, setSource] = useState<{name: string; text: string} | null>(
    null
  );
  const chartId = chart.chart_id;
  // The alerts feature listens for `study.addAlert` and offers Create alert.
  const alertsOffered = runtime.commands
    .list()
    .some(c => c.id === 'alert.create');
  const readSource = (study: StudyState, name: string) => {
    if (catalogEntry(catalog, study) || study.version === 0) {
      setSource({name, text: t('Loading source…')});
      void runtime.clients.studies.catalogScript(study.script_id).then(
        script =>
          void setSource({
            name,
            text: script.source ?? t('Source unavailable for this plugin'),
          }),
        failure =>
          void setSource({
            name,
            text:
              failure instanceof Error
                ? failure.message
                : t('Source unavailable'),
          })
      );
      return;
    }
    void editPython(runtime, study.script_id, study.version).catch(
      failure => void runtime.notifier.notify(String(failure), 'error')
    );
  };
  return (
    <>
      <div
        className={`${styles.legend} ${scaleLeft ? styles.legendScaleLeft : ''}`}
        role="region"
        tabIndex={0}
        aria-label={t('Active indicators')}
        data-drawing-active={drawingTool !== null}
        data-testid="study-legend"
        data-collapsed={collapsed}
      >
        {chart.studies.length > 0 && (
          <button
            type="button"
            className={`j-btn j-btn--ghost j-btn--icon j-btn--sm ${styles.legendFold}`}
            aria-label={
              collapsed
                ? t('Show indicator legend')
                : t('Hide indicator legend')
            }
            aria-expanded={!collapsed}
            title={
              collapsed
                ? t('Show {{count}} indicators', {
                    count: chart.studies.length,
                  })
                : t('Fold the indicator legend')
            }
            data-testid="legend-collapse"
            onClick={() => {
              const saved = (
                workspace.panels as Record<string, unknown> | undefined
              )?.[LEGEND_PANEL_KEY] as Record<string, unknown> | undefined;
              runtime.dispatch({
                type: 'setPanel',
                featureId: LEGEND_PANEL_KEY,
                state: {...saved, [chartId]: !collapsed},
              });
            }}
          >
            {collapsed ? (
              <ChevronDown size={13} aria-hidden="true" />
            ) : (
              <ChevronUp size={13} aria-hidden="true" />
            )}
            {collapsed && (
              <span className={styles.legendCount}>{chart.studies.length}</span>
            )}
          </button>
        )}
        {(collapsed ? [] : chart.studies.slice(0, MAX_LEGEND_ROWS)).map(
          (study, index) => {
            const entry = catalogEntry(catalog, study);
            const name = studyName(catalog, study);
            const summary =
              study.style.status_inputs && statusLine.indicator_inputs
                ? inputsSummary(study, entry)
                : '';
            const shown = shownOnInterval(study.style, chart.timeframe);
            const values =
              study.visible && shown && statusLine.indicator_values
                ? statusValues(
                    results[studyKey(chartId, study.study_id)],
                    study,
                    barMs
                  )
                : [];
            const owned = study.version > 0;
            const sourceOff =
              !owned &&
              (runtime.clients.demo || entry?.source_available === false);
            const error = errors[study.study_id];
            return (
              <div key={study.study_id}>
                <div
                  className={`${styles.legendRow} ${study.visible && shown ? '' : styles.hidden}`}
                  data-testid={`legend-${study.study_id}`}
                  title={shown ? undefined : t('Hidden on this interval')}
                >
                  <span>
                    {name}
                    {owned && ` · v${study.version}`}
                    {summary && <span className="j-muted"> {summary}</span>}
                    {values.map(value => (
                      <span
                        key={value.name}
                        className={styles.legendValue}
                        title={value.name}
                        data-testid={`legend-value-${study.study_id}-${value.name}`}
                      >
                        {/* The plot's colour marks its value; the text keeps
                          the legend's contrast. */}
                        <span
                          className={styles.legendSwatch}
                          style={{background: value.color}}
                          aria-hidden="true"
                        />
                        {value.text}
                      </span>
                    ))}
                  </span>
                  {alertsOffered && (
                    <button
                      type="button"
                      className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                      aria-label={t('Add alert on {{name}}', {name})}
                      title={t('Add alert on this indicator')}
                      data-testid={`indicator-alert-${study.study_id}`}
                      onClick={() =>
                        void runtime.events.emit(
                          'study.addAlert',
                          studyAlertRequest(
                            chart,
                            study,
                            name,
                            results[studyKey(chartId, study.study_id)]
                          )
                        )
                      }
                    >
                      <Bell size={13} aria-hidden="true" />
                    </button>
                  )}
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('{{name}} settings', {name})}
                    data-testid={`indicator-settings-${study.study_id}`}
                    onClick={() =>
                      void runtime.indicatorSettings.set({
                        chartId,
                        studyId: study.study_id,
                      })
                    }
                  >
                    <Settings2 size={13} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('{{name}} source', {name})}
                    disabled={sourceOff}
                    title={
                      owned
                        ? t('Edit source')
                        : runtime.clients.demo
                          ? t('Connect a backend to read public Python source')
                          : sourceOff
                            ? t('Source unavailable for this plugin')
                            : t('Open public source')
                    }
                    onClick={() => void readSource(study, name)}
                  >
                    <Braces size={13} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={
                      study.visible
                        ? t('Hide {{name}}', {name})
                        : t('Show {{name}}', {name})
                    }
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'updateStudy',
                        chartId,
                        studyId: study.study_id,
                        patch: {visible: !study.visible},
                      })
                    }
                  >
                    {study.visible ? (
                      <Eye size={13} aria-hidden="true" />
                    ) : (
                      <EyeOff size={13} aria-hidden="true" />
                    )}
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Remove {{name}}', {name})}
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'removeStudy',
                        chartId,
                        studyId: study.study_id,
                      })
                    }
                  >
                    <X size={13} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('More actions for {{name}}', {name})}
                    aria-haspopup="menu"
                    aria-expanded={moreFor === study.study_id}
                    data-testid={`legend-more-${study.study_id}`}
                    onClick={() =>
                      void setMoreFor(
                        moreFor === study.study_id ? null : study.study_id
                      )
                    }
                  >
                    <Ellipsis size={13} aria-hidden="true" />
                  </button>
                </div>
                {moreFor === study.study_id && (
                  <div
                    className={`j-menu ${styles.legendMenu}`}
                    role="menu"
                    aria-label={t('{{name}} actions', {name})}
                  >
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      disabled={index === 0}
                      onClick={() => {
                        runtime.dispatch({
                          type: 'moveStudy',
                          chartId,
                          studyId: study.study_id,
                          offset: -1,
                        });
                        setMoreFor(null);
                      }}
                    >
                      {t('Move up')}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      disabled={index === chart.studies.length - 1}
                      onClick={() => {
                        runtime.dispatch({
                          type: 'moveStudy',
                          chartId,
                          studyId: study.study_id,
                          offset: 1,
                        });
                        setMoreFor(null);
                      }}
                    >
                      {t('Move down')}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      onClick={() => {
                        openObjectTree(runtime);
                        setMoreFor(null);
                      }}
                    >
                      {t('Object tree')}
                    </button>
                  </div>
                )}
                {error && study.visible && (
                  <LegendError
                    name={name}
                    error={error}
                    issue={issues[studyKey(chartId, study.study_id)]}
                    testId={`legend-error-${study.study_id}`}
                    onLogs={() =>
                      void runtime.commands.execute('shell.showPanel', {
                        slot: 'bottom-panel',
                        id: PINE_LOGS_PANEL,
                      })
                    }
                  />
                )}
              </div>
            );
          }
        )}
        {!collapsed && chart.studies.length > MAX_LEGEND_ROWS && (
          <button
            type="button"
            className={`j-btn j-btn--ghost j-btn--sm ${styles.legendRow}`}
            data-testid="legend-overflow"
            title={chart.studies
              .slice(MAX_LEGEND_ROWS)
              .map(study => studyName(catalog, study))
              .join(', ')}
            onClick={() => void openObjectTree(runtime)}
          >
            {t('{{count}} more', {
              count: chart.studies.length - MAX_LEGEND_ROWS,
            })}
          </button>
        )}
      </div>
      {source && (
        <ScriptDialog
          title={t('{{name}} source', {name: source.name})}
          onClose={() => void setSource(null)}
        >
          <textarea
            className={styles.source}
            aria-label={t('Public indicator source')}
            value={source.text}
            readOnly
          />
        </ScriptDialog>
      )}
    </>
  );
}
