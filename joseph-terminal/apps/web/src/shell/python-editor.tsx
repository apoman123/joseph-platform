/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Script editor: tabs of Python and Pine Script sources in a
 * lazily loaded code view, with diagnostics, console, outline and status
 * bar, plus simulations, market scans and alerts. A new script picks its
 * language and role; a Pine tab is checked by the Market service as it is
 * typed (debounced), saved with `language: 'pine'`, and `.pine` files are
 * imported from the file picker or dropped on the editor.
 */

'use client';
import {
  ApiError,
  type AlertJob,
  type AlertSubscription,
  type ScriptConsole,
  type ScriptDiagnostic,
  type ScriptImportResult,
  type ScriptInput,
  type ScriptResult,
  type ScriptVersion,
  type ScanJob,
  type Venue,
  type MarketType,
} from '@joseph/contracts';
import {
  DEFAULT_KEYMAP,
  activeChart,
  contextBindings,
} from '@joseph/terminal-shell';
import {
  Suspense,
  createElement,
  lazy,
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactElement,
} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {useStore, type WebFeature} from './react-bindings';
import {attachPython, pythonState} from './python-state';
import {
  pineDraft,
  pineTemplate,
  problemSummary,
  usePineCheck,
  type PineCheckResult,
} from './pine-authoring';
import {
  ImportSelectionError,
  confirmCollisions,
  prepareImport,
  pythonImportRefusal,
  readImportSelection,
  type SkippedFile,
} from './script-import';
import {DEMO_RUN} from './demo-owned-scripts';
import {shellManifest} from '../features/shell/manifest';
import type {JumpRequest, ScriptLanguage} from './editor/code-editor';
import {
  editorKeys,
  pineOutline,
  pythonOutline,
  type EditorCommand,
} from './editor/model';
import styles from './script-ui.module.css';

/** The code view, loaded on first use so CodeMirror stays out of the first bundle. */
const CodeEditor = lazy(() =>
  import('./editor/code-editor').then(module => ({default: module.CodeEditor}))
);

/** Editor keys from the keymap contract's editor text context. */
const EDITOR_KEYS = editorKeys(contextBindings(DEFAULT_KEYMAP, 'editorText'));

/** Supported independent source roles in editor order. */
export const PYTHON_KINDS = [
  'indicator',
  'strategy',
  'library',
  'filter',
  'alert',
] as const;
/** Independent script role. */
type Kind = (typeof PYTHON_KINDS)[number];

/**
 * Returns the default inputs stored with a new template, so the chart's
 * settings dialog can edit the inputs the template reads.
 * @param kind Indicator, strategy, library, filter or alert role.
 * @return Pretty-printed JSON object of input defaults.
 */
export function templateDefaults(kind: Kind): string {
  const defaults: Record<Kind, Record<string, number>> = {
    indicator: {length: 20},
    strategy: {},
    library: {},
    filter: {minimum_price: 10},
    alert: {threshold: 200},
  };
  return JSON.stringify(defaults[kind], null, 2);
}

/**
 * Creates a concrete, executable example inheriting the role's own abstract base.
 * @param kind Indicator, strategy, library, filter or alert role.
 * @return Python source with one concrete class and the required override.
 */
export function pythonTemplate(kind: Kind): string {
  const base = kind.charAt(0).toUpperCase() + kind.slice(1);
  const implementations = {
    indicator:
      '    def on_bar(self, ctx):\n        """Plots a configurable average using closed source bars."""\n        length = ctx.input("length", 20, minimum=1, maximum=500)\n        ctx.plot("Average", ctx.sma(length=int(length)))\n',
    strategy:
      '    def on_bar(self, ctx):\n        """Simulates next-bar-open fills; never places live orders."""\n        fast = ctx.sma(length=10)\n        slow = ctx.sma(length=30)\n        if fast is not None and slow is not None:\n            ctx.plot("Fast", fast)\n            ctx.plot("Slow", slow, color="#e66fd2")\n            if fast > slow and ctx.position_size == 0:\n                ctx.entry("long", quantity=1)\n            elif fast < slow and ctx.position_size > 0:\n                ctx.close()\n',
    library:
      '    def exports(self):\n        """Exports reusable objects to explicitly pinned importers."""\n        def mean(values):\n            """Returns the mean of a nonempty numeric sequence."""\n            return sum(values) / len(values)\n        return {"mean": mean}\n',
    filter:
      '    def matches(self, ctx):\n        """Selects actual market quotes above the configured threshold."""\n        price = ctx.snapshot.get("last")\n        minimum = ctx.input("minimum_price", 10, minimum=0)\n        return price is not None and float(price) >= minimum\n',
    alert:
      '    def on_bar(self, ctx):\n        """Reports a condition; live jobs deliver only future closed bars."""\n        threshold = ctx.input("threshold", 200, minimum=0)\n        if ctx.bar["close"] > threshold:\n            ctx.alert("Price closed above threshold", name="above-threshold")\n',
  };
  return `from joseph_script import ${base}\n\n\nclass My${base}(${base}):\n    """User-owned ${kind} implementation."""\n\n${implementations[kind]}`;
}

/**
 * Parses a JSON object while refusing arrays, null and primitive values.
 * @param value Editor JSON text.
 * @return Object suitable for strict server validation.
 * @throws Error If parsing fails or the root is not an object.
 */
function object(value: string): Record<string, unknown> {
  const parsed: unknown = JSON.parse(value);
  if (!parsed || Array.isArray(parsed) || typeof parsed !== 'object') {
    throw new Error('Expected a JSON object.');
  }
  return parsed as Record<string, unknown>;
}

/**
 * Returns the fields a declared (imported) version carries into its next
 * version: the declaration flag, its module and helper modules, and the
 * settings the engine read from the class declarations. The engine reads
 * the declarations again on save, so these only keep the version whole.
 * @param version Loaded declared version.
 * @return Fields to merge into the save payload; absent ones stay
 *     undefined and are not serialized.
 */
export function declaredFields(version: ScriptVersion): Partial<ScriptInput> {
  return {
    declared: true,
    module: version.module,
    modules: version.modules,
    inputs: version.inputs,
    short_title: version.short_title,
    description: version.description,
    category: version.category,
    periods: version.periods,
    metrics: version.metrics,
  };
}

/** What the last import from the editor did. */
interface ImportOutcome {
  /** One outcome per script file. */
  scripts: ScriptImportResult['scripts'];
  /** Files left out, with the reason. */
  skipped: SkippedFile[];
}

/** One open document of the editor. */
export interface ScriptTab {
  /** Tab identity, stable while the tab is open. */
  id: string;
  /** Source language. */
  language: ScriptLanguage;
  /** Script role. */
  kind: Kind;
  /** Script slug. */
  slug: string;
  /** Display name. */
  name: string;
  /** Source text. */
  source: string;
  /** Default inputs as JSON text. */
  defaults: string;
  /** Pinned libraries as JSON text. */
  libraries: string;
  /** Other timeframes and symbols as JSON text. */
  requests: string;
  /** Whether plots share the price pane. */
  overlay: boolean;
  /** Saved version this tab edits, or null for a new script. */
  saved: ScriptVersion | null;
  /** Version number in the version picker. */
  selectedVersion: number;
  /** Problems the engine reported for this source. */
  diagnostics: ScriptDiagnostic[];
  /** Output of the last run, or null. */
  console: ScriptConsole | null;
  /**
   * State of the as-you-type check of a Pine source: `idle` before the
   * first answer, `ok`, `errors`, or `unavailable` without an answer.
   */
  check: PineCheckResult['state'] | 'idle';
}

/**
 * Returns whether a tab differs from its saved version.
 * @param tab Editor tab.
 * @return True for new scripts, edited sources or settings, and settings
 *     that are not valid JSON.
 */
export function isDirty(tab: ScriptTab): boolean {
  const saved = tab.saved;
  if (!saved) return true;
  try {
    if (tab.language === 'pine') {
      // A Pine script's name and overlay come from its declaration.
      return (
        tab.source !== saved.source ||
        tab.slug !== saved.script_id ||
        JSON.stringify(object(tab.libraries)) !==
          JSON.stringify(saved.libraries ?? {})
      );
    }
    return (
      tab.source !== saved.source ||
      tab.slug !== saved.script_id ||
      tab.name !== saved.name ||
      tab.overlay !== saved.overlay ||
      JSON.stringify(object(tab.defaults)) !==
        JSON.stringify(saved.defaults ?? {}) ||
      JSON.stringify(object(tab.libraries)) !==
        JSON.stringify(saved.libraries ?? {}) ||
      JSON.stringify(object(tab.requests)) !==
        JSON.stringify(saved.requests ?? {})
    );
  } catch {
    // Settings that do not parse cannot match the saved version.
    return true;
  }
}

/**
 * Creates a tab for a new script of a role.
 * @param id Tab identity.
 * @param kind Script role.
 * @param language Python or Pine.
 * @return The tab, with the role's template.
 */
function newTab(id: string, kind: Kind, language: ScriptLanguage): ScriptTab {
  const pine = language === 'pine';
  return {
    id,
    language,
    kind,
    slug: pine ? `my-pine-${kind}` : `my-${kind}`,
    name: pine ? `My Pine ${kind}` : `My ${kind}`,
    source: pine ? pineTemplate(kind) : pythonTemplate(kind),
    defaults: pine ? '{}' : templateDefaults(kind),
    libraries: '{}',
    requests: '{}',
    overlay: true,
    saved: null,
    selectedVersion: 1,
    diagnostics: [],
    console: null,
    check: 'idle',
  };
}

/**
 * Creates the tab contents of a saved version.
 * @param id Tab identity.
 * @param version Saved immutable version.
 * @return The tab, clean against that version.
 */
function versionTab(id: string, version: ScriptVersion): ScriptTab {
  return {
    id,
    language: version.language === 'pine' ? 'pine' : 'python',
    kind: version.kind,
    slug: version.script_id,
    name: version.name,
    source: version.source,
    defaults: JSON.stringify(version.defaults ?? {}, null, 2),
    libraries: JSON.stringify(version.libraries ?? {}, null, 2),
    requests: JSON.stringify(version.requests ?? {}, null, 2),
    overlay: version.overlay ?? true,
    saved: version,
    selectedVersion: version.version,
    diagnostics: [],
    console: null,
    check: 'idle',
  };
}

/**
 * Renders the script editor: tabs, code view, outline, problems, console,
 * status bar and the five role-specific workflows.
 * @param props Authenticated terminal runtime.
 * @return Editor, real execution reports, filter progress and alert controls.
 * @throws Error Never in practice: the editor always holds a tab.
 */
export function PythonEditor({
  runtime,
}: {
  runtime: TerminalRuntime;
}): ReactElement {
  const state = pythonState(runtime);
  const catalog = useStore(state.catalog);
  const editing = useStore(state.editing);
  const workspace = useStore(runtime.workspace);
  const chart = activeChart(workspace);
  const nextTab = useRef(1);
  const [tabs, setTabs] = useState<ScriptTab[]>(() => [
    newTab('tab-0', 'indicator', 'python'),
  ]);
  const [activeId, setActiveId] = useState('tab-0');
  const tab = tabs.find(item => item.id === activeId) ?? tabs[0];
  if (!tab) throw new Error('the editor always has a tab');
  const {kind, slug, name, source, defaults, libraries, requests, overlay} =
    tab;
  const saved = tab.saved;
  const selectedVersion = tab.selectedVersion;
  const pine = tab.language === 'pine';
  const [busy, setBusy] = useState(false);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [result, setResult] = useState<ScriptResult | null>(null);
  const [scan, setScan] = useState<ScanJob | null>(null);
  const [market, setMarket] = useState<Venue>('nasdaq');
  const [marketType, setMarketType] = useState<MarketType>('stock');
  const [maximum, setMaximum] = useState(100);
  const [history, setHistory] = useState(0);
  const [alerts, setAlerts] = useState<AlertJob[]>([]);
  const [subscriptions, setSubscriptions] = useState<AlertSubscription[]>([]);
  const [targets, setTargets] = useState<string[]>([]);
  const [equity, setEquity] = useState(10000);
  const [commission, setCommission] = useState(0);
  const [slippage, setSlippage] = useState(0);
  const [cursor, setCursor] = useState({line: 1, column: 1});
  const [jump, setJump] = useState<JumpRequest | null>(null);
  const [sidebar, setSidebar] = useState(true);
  const [newLanguage, setNewLanguage] = useState<ScriptLanguage>('python');
  const [importing, setImporting] = useState(false);
  const [imported, setImported] = useState<ImportOutcome | null>(null);
  const [dropping, setDropping] = useState(false);
  const pineFiles = useRef<HTMLInputElement>(null);
  // Changes fields of one tab.
  const updateTab = useCallback((id: string, patch: Partial<ScriptTab>) => {
    setTabs(current =>
      current.map(item => (item.id === id ? {...item, ...patch} : item))
    );
  }, []);
  // Changes fields of the active tab.
  const update = (patch: Partial<ScriptTab>) => void updateTab(tab.id, patch);
  const load = useCallback(async () => {
    state.catalog.set(await state.client.list());
    // DEMO keeps Pine scripts only: no alert jobs or subscriptions.
    if (runtime.config.demo) return;
    setAlerts(await state.client.alerts());
    setSubscriptions(
      (await runtime.clients.strategy.listAlertSubscriptions()).subscriptions
    );
  }, [runtime, state]);
  useEffect(() => {
    void load().catch(error => void setFailure(String(error)));
  }, [load]);
  // Opens a saved version: in its script's tab when one is open,
  // otherwise in a new tab.
  const adopt = useCallback((version: ScriptVersion) => {
    setTabs(current => {
      const open = current.find(
        item =>
          item.saved?.script_id === version.script_id ||
          (item.saved === null &&
            item.language === (version.language ?? 'python') &&
            item.slug === version.script_id)
      );
      const id = open?.id ?? `script:${version.script_id}`;
      setActiveId(id);
      const next = versionTab(id, version);
      return open
        ? current.map(item => (item.id === id ? next : item))
        : [...current, next];
    });
    setResult(null);
    setMessage(null);
    setFailure(null);
  }, []);
  useEffect(() => {
    if (editing) adopt(editing);
  }, [editing, adopt]);
  /**
   * Runs one editor action, reporting failures. Script errors with
   * diagnostics mark the tab's source and show what it printed.
   * @param work Action.
   */
  const run = async (work: () => Promise<void>) => {
    const id = tab.id;
    setBusy(true);
    setFailure(null);
    setMessage(null);
    try {
      await work();
    } catch (error) {
      setFailure(error instanceof Error ? error.message : String(error));
      if (error instanceof ApiError && error.body.diagnostics) {
        updateTab(id, {
          diagnostics: error.body.diagnostics,
          console: error.body.console ?? null,
        });
      }
    } finally {
      setBusy(false);
    }
  };
  const declared = saved?.declared === true ? saved : null;
  const draft = (): ScriptInput =>
    pine
      ? pineDraft({
          slug,
          kind,
          name,
          source,
          defaults: object(defaults),
          libraries: object(libraries) as ScriptInput['libraries'],
          expectedVersion: saved?.version ?? null,
        })
      : {
          script_id: slug,
          kind,
          name,
          source,
          defaults: object(defaults),
          libraries: object(libraries) as ScriptInput['libraries'],
          requests: object(requests) as ScriptInput['requests'],
          overlay,
          ...(saved ? {expected_version: saved.version} : {}),
          ...(declared ? declaredFields(declared) : {}),
        };
  // The draft a Pine tab is checked with as it is typed; library pins that
  // do not parse yet leave the last check in place.
  let liveDraft: ScriptInput | null = null;
  if (pine) {
    try {
      liveDraft = draft();
    } catch {
      // Pins are being typed; the save reports them.
    }
  }
  usePineCheck(
    state.client,
    liveDraft,
    (id, checked) => {
      const declaration = checked.declaration;
      updateTab(id, {
        diagnostics: checked.diagnostics,
        check: checked.state,
        ...(declaration
          ? {
              name: declaration.title || name,
              overlay: declaration.overlay,
            }
          : {}),
      });
    },
    tab.id
  );
  const ensureSaved = () => {
    if (!saved || isDirty(tab)) {
      throw new Error(
        'Save this source and its configuration before executing the pinned version.'
      );
    }
    return saved;
  };
  /**
   * Saves the active tab as a new immutable version.
   * @return The saved version.
   */
  const saveVersion = async (): Promise<ScriptVersion> => {
    setSaving(true);
    try {
      const version = await state.client.save(draft());
      updateTab(tab.id, {...versionTab(tab.id, version), console: tab.console});
      state.catalog.set(await state.client.list());
      setMessage(`Saved immutable v${version.version}.`);
      return version;
    } finally {
      setSaving(false);
    }
  };
  const fresh = (role: Kind, language: ScriptLanguage = 'python') => {
    const id = `tab-${nextTab.current++}`;
    setTabs(current => [...current, newTab(id, role, language)]);
    setActiveId(id);
    setResult(null);
    setScan(null);
    setMessage(null);
    setFailure(null);
  };
  /**
   * Closes a tab, asking first when it has unsaved changes; the last tab
   * is replaced by a new indicator.
   * @param id Tab identity.
   */
  const closeTab = (id: string) => {
    const closing = tabs.find(item => item.id === id);
    if (!closing) return;
    if (
      isDirty(closing) &&
      closing.source !== newTab(id, closing.kind, closing.language).source &&
      !window.confirm(`Close ${closing.name} without saving?`)
    ) {
      return;
    }
    const rest = tabs.filter(item => item.id !== id);
    if (rest.length === 0) {
      const replacement = newTab(
        `tab-${nextTab.current++}`,
        'indicator',
        'python'
      );
      setTabs([replacement]);
      setActiveId(replacement.id);
      return;
    }
    setTabs(rest);
    if (id === activeId) setActiveId(rest[rest.length - 1]?.id ?? '');
  };
  useEffect(() => {
    if (!scan || !['pending', 'running'].includes(scan.status)) return;
    let disposed = false;
    const timer = setTimeout(() => {
      void state.client.scanStatus(scan.job_id).then(
        value => {
          if (!disposed) setScan(value);
        },
        error => {
          if (!disposed) {
            setFailure(String(error));
            setScan(null);
          }
        }
      );
    }, 1000);
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [state, scan]);
  const runtimeEnabled = catalog?.runtime_enabled === true;
  const visual = kind !== 'library' && kind !== 'filter';
  const onChart = chart.studies.find(
    study => study.study_id === saved?.script_id
  );
  const dirty = isDirty(tab);
  // DEMO keeps Pine scripts in memory; Python needs the market engine.
  const offline = runtime.config.demo && !pine;
  // Pine runs in the Market service itself; Python needs its runner.
  const canRun = pine ? !runtime.config.demo : runtimeEnabled;
  /**
   * Returns the run request of a version on the active chart: the
   * simulation settings only for a Python strategy. Pine strategies use
   * their own properties and every other kind sends none, so a non-strategy
   * run never carries backtest settings.
   * @param version Saved version.
   * @return The request body.
   */
  const runBody = (version: ScriptVersion) => ({
    version: version.version,
    instrument_id: chart.instrument_id,
    tf: chart.timeframe,
    limit: 2000,
    ...(pine || kind !== 'strategy'
      ? {}
      : {
          initial_equity: equity,
          commission_bps: commission,
          slippage_bps: slippage,
        }),
  });
  /**
   * Saves when needed, then previews the script on the chart's closed bars
   * and updates its study on the chart (Ctrl/Cmd+Enter).
   */
  const saveAndRun = () =>
    void run(async () => {
      if (offline) {
        setMessage('Connect the market engine to save or execute scripts.');
        return;
      }
      const version = saved && !dirty ? saved : await saveVersion();
      if (!visual) {
        await state.client.validate(draft());
        setMessage(
          `Saved v${version.version}; ${kind} scripts run from their own panel.`
        );
        return;
      }
      if (pine && runtime.config.demo) {
        if (chart.view_type !== 'heatmap') {
          attachPython(runtime, chart, version);
        }
        setMessage(
          `Saved v${version.version} and put it on the chart. ${DEMO_RUN}`
        );
        return;
      }
      if (!canRun) {
        setMessage(
          `Saved v${version.version}. Running needs JOSEPH_SCRIPT_RUNTIME=docker and the runner image.`
        );
        return;
      }
      const output = await state.client.run(
        version.script_id,
        runBody(version)
      );
      setResult(output);
      updateTab(tab.id, {diagnostics: [], console: output.console ?? null});
      if (chart.view_type !== 'heatmap') {
        attachPython(runtime, chart, version);
        setMessage(`Ran v${version.version} and updated it on the chart.`);
      } else {
        setMessage(`Ran v${version.version}.`);
      }
    });
  /** Saves the active tab when it has changes (Ctrl/Cmd+S). */
  const saveShortcut = () =>
    void run(async () => {
      if (offline) {
        setMessage('Connect the market engine to save scripts.');
        return;
      }
      if (saved && !dirty) {
        setMessage(`No changes since v${saved.version}.`);
        return;
      }
      await saveVersion();
      updateTab(tab.id, {diagnostics: []});
    });
  const command = (id: EditorCommand) => {
    if (id === 'editor.save') saveShortcut();
    else if (id === 'editor.run') saveAndRun();
    else if (id === 'editor.tab.close') closeTab(tab.id);
    else if (id === 'editor.sidebar.toggle') setSidebar(shown => !shown);
  };
  /**
   * Imports `.pine` (and, with the runtime, `.py`) files through the Market
   * service's import: libraries first, a second file for one script id
   * left out, and files that would add a version to an existing script
   * imported only when the user agrees.
   * @param list Chosen or dropped files.
   */
  const importFiles = (list: FileList | readonly File[] | null) =>
    void run(async () => {
      if (!list || list.length === 0) return;
      setImporting(true);
      setImported(null);
      try {
        const selection = await readImportSelection(list);
        const existing =
          catalog?.scripts ?? (await state.client.list()).scripts;
        const {files, skipped} = prepareImport(
          selection,
          existing,
          runtimeEnabled ? null : pythonImportRefusal(runtime.config.demo),
          confirmCollisions
        );
        const [first, ...rest] = files;
        if (!first) {
          setImported({scripts: [], skipped});
          setMessage('Nothing to import.');
          return;
        }
        const answer = await state.client.importScripts({
          files: [first, ...rest],
        });
        setImported({
          scripts: answer.scripts,
          skipped: [
            ...skipped,
            ...(answer.skipped ?? []).map(row => ({
              path: row.path ?? '',
              reason: row.reason ?? '',
            })),
          ],
        });
        const listed = await state.client.list();
        state.catalog.set(listed);
        const done = answer.scripts.filter(row => row.status !== 'failed');
        // Opens the first imported script that is not a library.
        const opened = done.find(row => row.kind !== 'library') ?? done[0];
        const version = listed.scripts.find(
          row => row.script_id === opened?.script_id
        );
        if (version) adopt(version);
        setMessage(
          `Imported ${done.length} of ${answer.scripts.length} script${answer.scripts.length === 1 ? '' : 's'}.`
        );
      } catch (error) {
        if (error instanceof ImportSelectionError) {
          setFailure(error.message);
          return;
        }
        throw error;
      } finally {
        setImporting(false);
        if (pineFiles.current) pineFiles.current.value = '';
      }
    });
  const outline = pine ? pineOutline(source) : pythonOutline(source);
  const saveState = saving
    ? 'Saving…'
    : dirty
      ? saved
        ? 'Unsaved changes'
        : 'Not saved'
      : `Saved v${saved?.version ?? 0}`;
  const checkState = !pine
    ? null
    : tab.check === 'idle'
      ? 'Checking…'
      : tab.check === 'unavailable'
        ? 'Not checked'
        : problemSummary(tab.diagnostics);
  const chartState = !onChart
    ? 'Not on chart'
    : onChart.version === saved?.version
      ? `On chart v${onChart.version ?? ''}`
      : `On chart v${onChart.version ?? ''} (older)`;
  return (
    <section
      className={styles.editor}
      aria-label="Python scripts"
      data-dropping={dropping}
      onDragOver={event => {
        if (!event.dataTransfer.types.includes('Files')) return;
        event.preventDefault();
        setDropping(true);
      }}
      onDragLeave={event => {
        if (event.currentTarget === event.target) setDropping(false);
      }}
      onDrop={event => {
        if (event.dataTransfer.files.length === 0) return;
        event.preventDefault();
        setDropping(false);
        importFiles(event.dataTransfer.files);
      }}
    >
      <div className={styles.toolbar}>
        <label>
          Language{' '}
          <select
            className="j-select"
            aria-label="New script language"
            value={newLanguage}
            onChange={event =>
              void setNewLanguage(
                event.target.value === 'pine' ? 'pine' : 'python'
              )
            }
          >
            <option value="python">Python</option>
            <option value="pine">Pine Script v6</option>
          </select>
        </label>
        {PYTHON_KINDS.map(role => (
          <button
            key={role}
            type="button"
            className="j-btn"
            disabled={busy}
            onClick={() => void fresh(role, newLanguage)}
          >
            New {role}
          </button>
        ))}
        <button
          type="button"
          className="j-btn"
          disabled={busy || importing}
          title="Import .pine files (or drop them on the editor)"
          onClick={() => pineFiles.current?.click()}
        >
          Import .pine
        </button>
        <input
          ref={pineFiles}
          type="file"
          accept=".pine"
          multiple
          hidden
          aria-label="Pine files to import"
          data-testid="pine-import-input"
          onChange={event => void importFiles(event.target.files)}
        />
        <label>
          My scripts{' '}
          <select
            className="j-select"
            value={saved?.script_id ?? ''}
            onChange={event => {
              const row = catalog?.scripts.find(
                item => item.script_id === event.target.value
              );
              if (row) adopt(row);
            }}
          >
            <option value="">Unsaved source</option>
            {catalog?.scripts.map(row => (
              <option key={row.script_id} value={row.script_id}>
                {row.name} · {row.kind} · v{row.version}
              </option>
            ))}
          </select>
        </label>
        {catalog?.next_offset != null && (
          <button
            className="j-btn"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const next = await state.client.list(catalog.next_offset ?? 0);
                state.catalog.set({
                  ...next,
                  scripts: [...catalog.scripts, ...next.scripts],
                });
              })
            }
          >
            Load more scripts
          </button>
        )}
        {saved && (
          <>
            <label>
              Version{' '}
              <input
                className="j-input"
                type="number"
                min={1}
                value={selectedVersion}
                onChange={event =>
                  void update({selectedVersion: Number(event.target.value)})
                }
              />
            </label>
            <button
              className="j-btn"
              disabled={busy}
              onClick={() =>
                void run(
                  async () =>
                    void adopt(
                      await state.client.get(saved.script_id, selectedVersion)
                    )
                )
              }
            >
              Load version
            </button>
          </>
        )}
      </div>
      <p className={styles.notice}>
        {runtime.config.demo
          ? 'DEMO keeps Pine scripts for this session and checks them with the editor; connect the market engine to compile them fully, to run them and for Python. DEMO never fabricates executed script results.'
          : runtimeEnabled
            ? 'Isolated Python runtime enabled · closed bars · strategy fills are simulations. Live notifications require an explicitly enabled alert job.'
            : 'Authoring is available. Execution requires JOSEPH_SCRIPT_RUNTIME=docker and the prebuilt runner image (README).'}{' '}
        {chart.instrument_id} · {chart.timeframe}
      </p>
      {pine && (
        <p className={styles.notice} data-testid="pine-note">
          Pine Script v6: the script is checked as you type. Its name, overlay
          and inputs come from its declarations; edit inputs from the
          study&apos;s settings on the chart.
        </p>
      )}
      {dropping && (
        <p className={styles.notice} data-testid="pine-drop">
          Drop .pine files to import them.
        </p>
      )}
      {declared && (
        <p className={styles.notice} data-testid="declared-note">
          Imported script: the name, overlay, default inputs and other
          timeframes / symbols come from the class declarations and are read
          again on every save. Edit them in the source.
          {declared.module ? ` Module ${declared.module}.` : ''}
          {Object.keys(declared.modules ?? {}).length > 0
            ? ` Helper modules bundled: ${Object.keys(declared.modules ?? {}).join(', ')}.`
            : ''}
        </p>
      )}
      <div className={styles.fields}>
        <label className={styles.field}>
          Script ID
          <input
            className="j-input"
            value={slug}
            disabled={saved !== null}
            onChange={event => void update({slug: event.target.value})}
          />
        </label>
        <label className={styles.field}>
          Name
          <input
            className="j-input"
            value={name}
            readOnly={declared !== null || pine}
            title={pine ? 'The declaration statement’s title' : undefined}
            onChange={event => void update({name: event.target.value})}
          />
        </label>
        <label className={styles.field}>
          Kind
          <input
            className="j-input"
            readOnly
            value={pine ? `Pine ${kind}` : kind}
          />
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={overlay}
            disabled={declared !== null || pine}
            onChange={event => void update({overlay: event.target.checked})}
          />
          Overlay price chart
        </label>
      </div>
      <div className={styles.tabs} role="tablist" aria-label="Open scripts">
        {tabs.map(item => (
          <span
            key={item.id}
            className={styles.tab}
            data-active={item.id === tab.id}
          >
            <button
              type="button"
              role="tab"
              aria-selected={item.id === tab.id}
              className={styles.tabLabel}
              onClick={() => void setActiveId(item.id)}
            >
              {item.name}
              {item.language === 'pine' ? ' (Pine)' : ''}
              {isDirty(item) && (
                <span className={styles.dirty} aria-label="unsaved">
                  {' ●'}
                </span>
              )}
            </button>
            <button
              type="button"
              className={styles.tabClose}
              aria-label={`Close ${item.name}`}
              onClick={() => void closeTab(item.id)}
            >
              ×
            </button>
          </span>
        ))}
      </div>
      <div className={styles.workbench} data-sidebar={sidebar}>
        {sidebar && (
          <nav className={styles.outline} aria-label="Outline">
            {outline.length === 0 && (
              <p className={styles.notice}>No definitions yet.</p>
            )}
            {outline.map(entry => (
              <button
                key={`${entry.line}:${entry.name}`}
                type="button"
                className={styles.outlineItem}
                data-depth={entry.depth}
                onClick={() =>
                  void setJump({
                    line: entry.line,
                    column: 1,
                    seq: (jump?.seq ?? 0) + 1,
                  })
                }
              >
                <span className={styles.outlineKind}>{entry.kind}</span>{' '}
                {entry.name}
              </button>
            ))}
          </nav>
        )}
        <div className={styles.code}>
          <Suspense
            fallback={<p className={styles.notice}>Loading the editor…</p>}
          >
            <CodeEditor
              className={styles.codeHost}
              docId={tab.id}
              value={source}
              language={tab.language}
              diagnostics={tab.diagnostics}
              keys={EDITOR_KEYS}
              label={pine ? 'Pine source' : 'Python source'}
              jump={jump}
              onChange={text => void update({source: text})}
              onCursor={(line, column) => void setCursor({line, column})}
              onCommand={command}
            />
          </Suspense>
        </div>
      </div>
      <div
        className={styles.statusBar}
        role="status"
        aria-label="Editor status"
      >
        <span>
          Ln {cursor.line}, Col {cursor.column}
        </span>
        <span>{pine ? 'Pine Script v6' : 'Python'}</span>
        <span data-testid="save-state">{saveState}</span>
        {checkState !== null && (
          <span data-testid="check-state">{checkState}</span>
        )}
        <span>{chartState}</span>
        <span className={styles.notice}>
          Ctrl/Cmd+S save · Ctrl/Cmd+Enter run and update on chart · Ctrl/Cmd+/
          comment · Ctrl/Cmd+B outline
        </span>
      </div>
      {tab.diagnostics.length > 0 && (
        <section className={styles.problems} aria-label="Problems">
          {tab.diagnostics.map((item, index) => (
            <button
              key={index}
              type="button"
              className={styles.problem}
              data-severity={item.severity}
              data-testid="problem"
              onClick={() =>
                void setJump({
                  line: item.line,
                  column: item.column,
                  seq: (jump?.seq ?? 0) + 1,
                })
              }
            >
              {item.severity === 'error' ? 'Error' : 'Warning'} · Line{' '}
              {item.line}, Col {item.column}: {item.message}
              {item.code && !item.message.startsWith(item.code)
                ? ` (${item.code})`
                : ''}
            </button>
          ))}
        </section>
      )}
      {imported && (
        <section className={styles.problems} aria-label="Import report">
          {imported.scripts.map(row => (
            <p key={row.path} data-status={row.status}>
              {row.path}: {row.status}
              {row.script_id ? ` · ${row.script_id}` : ''}
              {row.version ? ` v${row.version}` : ''}
              {row.error ? ` · ${row.error}` : ''}
            </p>
          ))}
          {imported.skipped.map(row => (
            <p key={`skip:${row.path}`} data-status="skipped">
              {row.path}: skipped · {row.reason}
            </p>
          ))}
        </section>
      )}
      {tab.console && (
        <section className={styles.console} aria-label="Console">
          <pre>{tab.console.lines.join('\n')}</pre>
          {tab.console.lines.length === 0 && (
            <p className={styles.notice}>The script printed nothing.</p>
          )}
          {tab.console.truncated && (
            <p className={styles.notice}>
              Output truncated at the runner&apos;s line or byte limit.
            </p>
          )}
        </section>
      )}
      <div className={styles.fields}>
        {!pine && (
          <label className={styles.field}>
            Default inputs (JSON)
            <textarea
              className="j-input"
              value={defaults}
              readOnly={declared !== null}
              onChange={event => void update({defaults: event.target.value})}
              rows={4}
            />
          </label>
        )}
        <label className={styles.field}>
          {pine
            ? 'Library pins by import path (JSON)'
            : 'Pinned libraries (JSON)'}
          <textarea
            className="j-input"
            placeholder={
              pine
                ? '{"me/BandMath/2": {"script_id": "band-math", "version": 2}}'
                : '{"math": {"script_id": "math-tools", "version": 1}}'
            }
            value={libraries}
            onChange={event => void update({libraries: event.target.value})}
            rows={4}
          />
        </label>
        {!pine && (
          <label className={styles.field}>
            Other timeframes / symbols (JSON)
            <textarea
              className="j-input"
              placeholder='{"daily": {"tf": "1d", "limit": 500}}'
              value={requests}
              readOnly={declared !== null}
              onChange={event => void update({requests: event.target.value})}
              rows={4}
            />
          </label>
        )}
      </div>
      <div className={styles.toolbar}>
        <button
          className="j-btn"
          disabled={busy || offline}
          onClick={() =>
            void run(async () => {
              const validation = await state.client.validate(draft());
              update({
                diagnostics: [...(validation.diagnostics ?? [])],
                ...(pine ? {check: 'ok' as const} : {}),
              });
              setMessage(
                'Source and dependency pins are valid. No code was executed.'
              );
            })
          }
        >
          Validate
        </button>
        <button
          className="j-btn"
          disabled={busy || offline}
          onClick={() =>
            void run(async () => {
              await saveVersion();
              update({diagnostics: []});
            })
          }
        >
          Save version
        </button>
        {saved && (
          <button
            className="j-btn"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await state.client.archive(saved.script_id);
                closeTab(tab.id);
                await load();
              })
            }
          >
            Archive source
          </button>
        )}
        {visual && (
          <>
            <button
              className="j-btn"
              disabled={busy || !canRun}
              onClick={() =>
                void run(async () => {
                  const version = ensureSaved();
                  const output = await state.client.run(
                    version.script_id,
                    runBody(version)
                  );
                  setResult(output);
                  update({diagnostics: [], console: output.console ?? null});
                })
              }
            >
              {kind === 'strategy' ? 'Run backtest' : 'Preview on closed bars'}
            </button>
            <button
              className="j-btn"
              disabled={
                busy ||
                !saved ||
                !(canRun || (pine && runtime.config.demo)) ||
                chart.view_type === 'heatmap'
              }
              onClick={() =>
                void run(async () => {
                  const version = ensureSaved();
                  attachPython(runtime, chart, version);
                  setMessage(
                    onChart
                      ? `Updated the chart's study to v${version.version}.`
                      : 'Pinned source added to this chart. New closed bars refresh the study.'
                  );
                })
              }
            >
              {onChart ? 'Update on chart' : 'Add to chart'}
            </button>
          </>
        )}
      </div>
      {kind === 'strategy' && !pine && (
        <div className={styles.toolbar}>
          <label>
            Initial equity
            <input
              className="j-input"
              type="number"
              min={1}
              value={equity}
              onChange={event => void setEquity(Number(event.target.value))}
            />
          </label>
          <label>
            Commission (bps)
            <input
              className="j-input"
              type="number"
              min={0}
              value={commission}
              onChange={event => void setCommission(Number(event.target.value))}
            />
          </label>
          <label>
            Slippage (bps)
            <input
              className="j-input"
              type="number"
              min={0}
              value={slippage}
              onChange={event => void setSlippage(Number(event.target.value))}
            />
          </label>
        </div>
      )}
      {kind === 'filter' && (
        <fieldset>
          <legend>Market filter</legend>
          <div className={styles.toolbar}>
            <label>
              Market
              <select
                className="j-select"
                value={market}
                onChange={event => void setMarket(event.target.value as Venue)}
              >
                {[
                  'nasdaq',
                  'nyse',
                  'cboe',
                  'twse',
                  'tpex',
                  'binance',
                  'hyperliquid',
                  'lighter',
                  'bitget',
                  'mexc',
                  'mock',
                ].map(value => (
                  <option key={value} value={value}>
                    {value}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Category
              <select
                className="j-select"
                value={marketType}
                onChange={event =>
                  void setMarketType(event.target.value as MarketType)
                }
              >
                {['stock', 'etf', 'spot', 'perp', 'rate'].map(value => (
                  <option key={value}>{value}</option>
                ))}
              </select>
            </label>
            <label>
              Maximum symbols
              <input
                className="j-input"
                type="number"
                min={1}
                max={10000}
                value={maximum}
                onChange={event => void setMaximum(Number(event.target.value))}
              />
            </label>
            <label>
              History bars (0 = snapshots)
              <input
                className="j-input"
                type="number"
                min={0}
                max={500}
                value={history}
                onChange={event => void setHistory(Number(event.target.value))}
              />
            </label>
            <button
              className="j-btn"
              disabled={
                busy ||
                !runtimeEnabled ||
                (!!scan && ['pending', 'running'].includes(scan.status))
              }
              onClick={() =>
                void run(async () => {
                  const version = ensureSaved();
                  setScan(
                    await state.client.scan(version.script_id, {
                      version: version.version,
                      venue: market,
                      market_type: marketType,
                      max_symbols: maximum,
                      history_bars: history,
                      tf: chart.timeframe,
                      inputs: object(defaults),
                    })
                  );
                })
              }
            >
              Scan market
            </button>
            {scan && ['pending', 'running'].includes(scan.status) && (
              <button
                className="j-btn"
                onClick={() =>
                  void run(
                    async () =>
                      void setScan(await state.client.cancelScan(scan.job_id))
                  )
                }
              >
                Cancel scan
              </button>
            )}
          </div>
          {scan && (
            <>
              <p role="status">
                {scan.status} · {scan.scanned}/{scan.total} evaluated ·{' '}
                {scan.universe_count} eligible · {(scan.matches ?? []).length}{' '}
                matches · {(scan.errors ?? []).length} errors {scan.error}
              </p>
              <div className={styles.toolbar}>
                {(scan.matches ?? []).map((match, index) => (
                  <button
                    key={index}
                    className="j-btn"
                    onClick={() => {
                      if (typeof match.instrument_id === 'string') {
                        runtime.dispatch({
                          type: 'setInstrument',
                          chartId: chart.chart_id,
                          instrumentId: match.instrument_id,
                        });
                      }
                    }}
                  >
                    {String(match.instrument_id)}
                  </button>
                ))}
              </div>
              <details>
                <summary>Per-symbol errors</summary>
                <pre>{JSON.stringify(scan.errors, null, 2)}</pre>
              </details>
            </>
          )}
        </fieldset>
      )}
      {['alert', 'indicator', 'strategy'].includes(kind) && (
        <fieldset>
          <legend>Live alerts on this script</legend>
          <p className={styles.notice}>
            Enabling pins this saved version and evaluates only future closed
            bars. Browser/UI is included; select external destinations below.
            Built-in alert conditions are in the Alert manager.
          </p>
          <div className={styles.toolbar}>
            {subscriptions
              .filter(sub => !['UI', 'EXECUTION'].includes(sub.channel))
              .map(sub => (
                <label key={sub.subscription_id} className="j-check">
                  <input
                    type="checkbox"
                    checked={targets.includes(sub.subscription_id)}
                    onChange={event =>
                      void setTargets(current =>
                        event.target.checked
                          ? [...current, sub.subscription_id]
                          : current.filter(id => id !== sub.subscription_id)
                      )
                    }
                  />
                  {sub.channel} · {sub.subscription_id}
                </label>
              ))}
            <button
              className="j-btn"
              disabled={busy || !runtimeEnabled}
              onClick={() =>
                void run(async () => {
                  const version = ensureSaved();
                  await state.client.saveAlert({
                    script_id: version.script_id,
                    version: version.version,
                    instrument_id: chart.instrument_id,
                    tf: chart.timeframe,
                    inputs: object(defaults),
                    subscription_ids: targets,
                    enabled: true,
                  });
                  await load();
                  setMessage('Future-bar Python alert enabled.');
                })
              }
            >
              Enable new live alert
            </button>
          </div>
          {alerts
            .filter(job => job.script_id && !job.script_id.includes(':'))
            .map(job => (
              <div key={job.job_id} className={styles.row}>
                <span>
                  {job.script_id} v{job.version} · {job.instrument_id} {job.tf}{' '}
                  · {job.enabled ? 'Enabled' : 'Disabled'} · {job.emitted}{' '}
                  alerts {job.last_error}
                </span>
                <button
                  className="j-btn"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      const {
                        job_id,
                        created_at_ms,
                        last_processed_ms,
                        last_error,
                        last_checked_ms,
                        emitted,
                        source_hash,
                        title,
                        state: jobState,
                        last_fired_ms,
                        fired_bar_ms,
                        ...body
                      } = job;
                      void source_hash;
                      void title;
                      void jobState;
                      void last_fired_ms;
                      void fired_bar_ms;
                      void created_at_ms;
                      void last_processed_ms;
                      void last_error;
                      void last_checked_ms;
                      void emitted;
                      await state.client.saveAlert(
                        {...body, enabled: !job.enabled},
                        job_id
                      );
                      await load();
                    })
                  }
                >
                  {job.enabled ? 'Disable' : 'Enable'}
                </button>
                <button
                  className="j-btn"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await state.client.deleteAlert(job.job_id);
                      await load();
                    })
                  }
                >
                  Delete alert
                </button>
              </div>
            ))}
        </fieldset>
      )}
      {busy && <p role="status">Working…</p>}
      {message && <p role="status">{message}</p>}
      {failure && <p role="alert">{failure}</p>}
      {result && (
        <section aria-label="Python execution report">
          <p>
            {result.data_source} ({result.feed_state}) · {result.bars_count}{' '}
            closed bars ·{' '}
            {result.complete
              ? 'Complete source window'
              : 'Partial source coverage'}{' '}
            · {result.source_hash}
          </p>
          {kind === 'strategy' && (
            <>
              <div className={styles.toolbar}>
                {Object.entries(result.metrics).map(([key, value]) => (
                  <span key={key}>
                    {key.replaceAll('_', ' ')}: {Number(value).toFixed(2)}
                  </span>
                ))}
              </div>
              <table className="j-table">
                <thead>
                  <tr>
                    <th>Fill bar (UTC)</th>
                    <th>Effect</th>
                    <th>Side</th>
                    <th>Price</th>
                    <th>Quantity</th>
                    <th>Fee</th>
                  </tr>
                </thead>
                <tbody>
                  {result.fills.map((fill, index) => (
                    <tr key={index}>
                      <td>{new Date(fill.time_ms).toISOString()}</td>
                      <td>{fill.effect}</td>
                      <td>{fill.side}</td>
                      <td>{fill.price}</td>
                      <td>{fill.quantity}</td>
                      <td>{fill.fee}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </>
          )}
          <p>
            {result.plots.length} plots · {result.visuals?.length ?? 0} drawings
            · {result.alerts?.length ?? 0} preview conditions (not delivered)
          </p>
        </section>
      )}
    </section>
  );
}

/**
 * Registers the Python editor as a discoverable bottom-panel contribution.
 * @param runtime Current terminal runtime; source remains private to the user.
 * @return Shell feature with an editor command and removable panel.
 */
export function pythonFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.python',
      'Python scripts',
      'Indicators, strategies, libraries, market filters and alert conditions.',
      {uiSlots: ['bottom-panel']}
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'python.editor',
        title: 'Open Python scripts editor',
        run: () =>
          ctx.commands.execute('shell.showPanel', {
            slot: 'bottom-panel',
            id: 'shell.python',
          }),
      });
      return ctx.slots.contribute('bottom-panel', {
        id: 'shell.python',
        title: 'Python editor',
        order: 20,
        icon: 'code',
        view: () => createElement(PythonEditor, {runtime}),
      });
    },
  };
}
