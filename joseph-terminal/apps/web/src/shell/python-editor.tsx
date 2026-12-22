/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Script editor: tabs of Python, Pine Script and Rust sources
 * in a lazily loaded code view, with diagnostics, console, outline and
 * status bar, plus simulations, market scans and alerts. A new script
 * picks its language and role; a Pine tab is checked by the Market service
 * as it is typed (debounced), saved with `language: 'pine'`, and `.pine`
 * files are imported from the file picker or dropped on the editor.
 */

'use client';
import {
  ApiError,
  type AlertJob,
  type AlertSubscription,
  type MarketType,
  type ScriptInput,
  type ScriptResult,
  type ScriptVersion,
  type ScanJob,
  type Venue,
} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {
  createElement,
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {useStore, type WebFeature} from './react-bindings';
import {attachPython, pythonState} from './python-state';
import {pineDraft, problemSummary, usePineCheck} from './pine-authoring';
import {
  ImportSelectionError,
  confirmCollisions,
  prepareImport,
  pythonImportRefusal,
  readImportSelection,
} from './script-import';
import {DEMO_RUN} from './demo-owned-scripts';
import {shellManifest} from '../features/shell/manifest';
import type {JumpRequest, ScriptLanguage} from './editor/code-editor';
import {
  pineOutline,
  pythonOutline,
  rustOutline,
  type EditorCommand,
} from './editor/model';
import {
  ScriptIdentityFields,
  ScriptSettingsFields,
  ScriptStrategyFields,
} from './python-editor-fields';
import {
  ScriptAlertsPanel,
  ScriptMarketFilterPanel,
} from './python-editor-workflows';
import {ScriptActionBar, ScriptEditorToolbar} from './python-editor-toolbar';
import {
  ScriptConsolePanel,
  ScriptImportReportPanel,
  ScriptProblemsPanel,
  ScriptRunReportPanel,
} from './python-editor-reports';
import {ScriptWorkbench} from './python-editor-workbench';
import {
  declaredFields,
  isDirty,
  newTab,
  object,
  rustDraft,
  versionTab,
  type ImportOutcome,
  type Kind,
  type ScriptTab,
} from './python-editor-model';
import styles from './script-ui.module.css';

export {
  PYTHON_KINDS,
  declaredFields,
  isDirty,
  pythonTemplate,
  templateDefaults,
} from './python-editor-model';
export type {ScriptTab} from './python-editor-model';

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
  const {t} = useTranslation('shell');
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
  const rust = tab.language === 'rust';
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
      : rust
        ? rustDraft({
            slug,
            kind,
            name,
            source,
            defaults: object(defaults),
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
        t(
          'Save this source and its configuration before executing the pinned version.'
        )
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
      setMessage(
        t('Saved immutable v{{version}}.', {version: version.version})
      );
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
      !window.confirm(t('Close {{name}} without saving?', {name: closing.name}))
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
  // Rust source runs through the Wasm paths, so it needs the build sandbox
  // rather than the Docker runner.
  const rustEnabled = catalog?.rust_enabled === true;
  const visual = kind !== 'library' && kind !== 'filter';
  const onChart = chart.studies.find(
    study => study.study_id === saved?.script_id
  );
  const dirty = isDirty(tab);
  // DEMO keeps Pine scripts in memory; Python and Rust need the market engine.
  const offline = runtime.config.demo && !pine;
  // Pine runs in the Market service itself; Rust runs in the build
  // sandbox's Wasm runner; Python needs its Docker runner.
  const canRun = pine
    ? !runtime.config.demo
    : rust
      ? rustEnabled
      : runtimeEnabled;
  /**
   * Returns the run request of a version on the active chart: the
   * simulation settings only for a Python or Rust strategy. Pine
   * strategies use their own properties and every other kind sends none,
   * so a non-strategy run never carries backtest settings.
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
        setMessage(t('Connect the market engine to save or execute scripts.'));
        return;
      }
      const version = saved && !dirty ? saved : await saveVersion();
      if (!visual) {
        await state.client.validate(draft());
        setMessage(
          t('Saved v{{version}}; {{kind}} scripts run from their own panel.', {
            version: version.version,
            kind,
          })
        );
        return;
      }
      if (pine && runtime.config.demo) {
        if (chart.view_type !== 'heatmap') {
          attachPython(runtime, chart, version);
        }
        setMessage(
          // DEMO_RUN doubles as a protocol error string and stays verbatim.
          t('Saved v{{version}} and put it on the chart.', {
            version: version.version,
          }) + ` ${DEMO_RUN}`
        );
        return;
      }
      if (!canRun) {
        setMessage(
          rust
            ? t(
                'Saved v{{version}}. Running needs the Rust script sandbox: set JOSEPH_SCRIPT_RUST_DIR to a writable directory with a wasm32 toolchain (README).',
                {version: version.version}
              )
            : t(
                'Saved v{{version}}. Running needs JOSEPH_SCRIPT_RUNTIME=docker and the runner image.',
                {version: version.version}
              )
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
        setMessage(
          t('Ran v{{version}} and updated it on the chart.', {
            version: version.version,
          })
        );
      } else {
        setMessage(t('Ran v{{version}}.', {version: version.version}));
      }
    });
  /** Saves the active tab when it has changes (Ctrl/Cmd+S). */
  const saveShortcut = () =>
    void run(async () => {
      if (offline) {
        setMessage(t('Connect the market engine to save scripts.'));
        return;
      }
      if (saved && !dirty) {
        setMessage(
          t('No changes since v{{version}}.', {version: saved.version})
        );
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
          setMessage(t('Nothing to import.'));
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
          answer.scripts.length === 1
            ? t('Imported {{done}} of {{total}} script.', {
                done: done.length,
                total: answer.scripts.length,
              })
            : t('Imported {{done}} of {{total}} scripts.', {
                done: done.length,
                total: answer.scripts.length,
              })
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
  const outline = pine
    ? pineOutline(source)
    : rust
      ? rustOutline(source)
      : pythonOutline(source);
  const saveState = saving
    ? t('Saving…')
    : dirty
      ? saved
        ? t('Unsaved changes')
        : t('Not saved')
      : t('Saved v{{version}}', {version: saved?.version ?? 0});
  const checkState = !pine
    ? null
    : tab.check === 'idle'
      ? t('Checking…')
      : tab.check === 'unavailable'
        ? t('Not checked')
        : problemSummary(tab.diagnostics);
  const chartState = !onChart
    ? t('Not on chart')
    : onChart.version === saved?.version
      ? t('On chart v{{version}}', {version: onChart.version ?? ''})
      : t('On chart v{{version}} (older)', {version: onChart.version ?? ''});
  return (
    <section
      className={styles.editor}
      aria-label={t('Script editor')}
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
      <ScriptEditorToolbar
        adopt={adopt}
        busy={busy}
        catalog={catalog}
        fresh={fresh}
        importFiles={importFiles}
        importing={importing}
        newLanguage={newLanguage}
        pineFiles={pineFiles}
        run={run}
        saved={saved}
        selectedVersion={selectedVersion}
        setNewLanguage={setNewLanguage}
        state={state}
        update={update}
      />
      <p className={styles.notice}>
        {runtime.config.demo
          ? t(
              'DEMO keeps Pine scripts for this session and checks them with the editor; connect the market engine to compile them fully, to run them and for Python and Rust. DEMO never fabricates executed script results.'
            )
          : rust
            ? rustEnabled
              ? t(
                  'Rust script sandbox enabled · closed bars · strategy fills are simulations. Live notifications require an explicitly enabled alert job.'
                )
              : t(
                  'Authoring is available. Running Rust needs the Rust script sandbox: set JOSEPH_SCRIPT_RUST_DIR to a writable directory with a wasm32 toolchain (README).'
                )
            : runtimeEnabled
              ? t(
                  'Isolated Python runtime enabled · closed bars · strategy fills are simulations. Live notifications require an explicitly enabled alert job.'
                )
              : t(
                  'Authoring is available. Execution requires JOSEPH_SCRIPT_RUNTIME=docker and the prebuilt runner image (README).'
                )}{' '}
        {chart.instrument_id} · {chart.timeframe}
      </p>
      {pine && (
        <p className={styles.notice} data-testid="pine-note">
          {t(
            "Pine Script v6: the script is checked as you type. Its name, overlay and inputs come from its declarations; edit inputs from the study's settings on the chart."
          )}
        </p>
      )}
      {dropping && (
        <p className={styles.notice} data-testid="pine-drop">
          {t('Drop .pine files to import them.')}
        </p>
      )}
      {declared && (
        <p className={styles.notice} data-testid="declared-note">
          {t(
            'Imported script: the name, overlay, default inputs and other timeframes / symbols come from the class declarations and are read again on every save. Edit them in the source.'
          )}
          {declared.module
            ? ` ${t('Module {{module}}.', {module: declared.module})}`
            : ''}
          {Object.keys(declared.modules ?? {}).length > 0
            ? ` ${t('Helper modules bundled: {{modules}}.', {
                modules: Object.keys(declared.modules ?? {}).join(', '),
              })}`
            : ''}
        </p>
      )}
      <ScriptIdentityFields
        declared={declared}
        kind={kind}
        name={name}
        overlay={overlay}
        pine={pine}
        rust={rust}
        saved={saved}
        slug={slug}
        update={update}
      />
      <div
        className={styles.tabs}
        role="tablist"
        aria-label={t('Open scripts')}
      >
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
              {item.language === 'pine'
                ? ' (Pine)'
                : item.language === 'rust'
                  ? ' (Rust)'
                  : ''}
              {isDirty(item) && (
                <span className={styles.dirty} aria-label={t('unsaved')}>
                  {' ●'}
                </span>
              )}
            </button>
            <button
              type="button"
              className={styles.tabClose}
              aria-label={t('Close {{name}}', {name: item.name})}
              onClick={() => void closeTab(item.id)}
            >
              ×
            </button>
          </span>
        ))}
      </div>
      <ScriptWorkbench
        command={command}
        jump={jump}
        outline={outline}
        setCursor={setCursor}
        setJump={setJump}
        sidebar={sidebar}
        source={source}
        tab={tab}
        update={update}
      />
      <div
        className={styles.statusBar}
        role="status"
        aria-label={t('Editor status')}
      >
        <span>
          {t('Ln {{line}}, Col {{column}}', {
            line: cursor.line,
            column: cursor.column,
          })}
        </span>
        <span>{pine ? 'Pine Script v6' : rust ? 'Rust' : 'Python'}</span>
        <span data-testid="save-state">{saveState}</span>
        {checkState !== null && (
          <span data-testid="check-state">{checkState}</span>
        )}
        <span>{chartState}</span>
        <span className={styles.notice}>
          {t(
            'Ctrl/Cmd+S save · Ctrl/Cmd+Enter run and update on chart · Ctrl/Cmd+/ comment · Ctrl/Cmd+B outline'
          )}
        </span>
      </div>
      {tab.diagnostics.length > 0 && (
        <ScriptProblemsPanel
          diagnostics={tab.diagnostics}
          jump={jump}
          setJump={setJump}
        />
      )}
      {imported && <ScriptImportReportPanel imported={imported} />}
      {tab.console && <ScriptConsolePanel scriptConsole={tab.console} />}
      <ScriptSettingsFields
        declared={declared}
        defaults={defaults}
        libraries={libraries}
        pine={pine}
        requests={requests}
        rust={rust}
        update={update}
      />
      <ScriptActionBar
        busy={busy}
        canRun={canRun}
        chart={chart}
        closeTab={closeTab}
        draft={draft}
        ensureSaved={ensureSaved}
        kind={kind}
        load={load}
        onChart={onChart}
        offline={offline}
        pine={pine}
        run={run}
        runBody={runBody}
        runtime={runtime}
        saveVersion={saveVersion}
        saved={saved}
        setResult={setResult}
        setMessage={setMessage}
        state={state}
        tab={tab}
        update={update}
        visual={visual}
      />
      {kind === 'strategy' && !pine && (
        <ScriptStrategyFields
          commission={commission}
          equity={equity}
          setCommission={setCommission}
          setEquity={setEquity}
          setSlippage={setSlippage}
          slippage={slippage}
        />
      )}
      {kind === 'filter' && (
        <ScriptMarketFilterPanel
          busy={busy}
          chart={chart}
          defaults={defaults}
          ensureSaved={ensureSaved}
          history={history}
          market={market}
          marketType={marketType}
          maximum={maximum}
          run={run}
          runtime={runtime}
          runtimeEnabled={rust ? rustEnabled : runtimeEnabled}
          scan={scan}
          setHistory={setHistory}
          setMarket={setMarket}
          setMarketType={setMarketType}
          setMaximum={setMaximum}
          setScan={setScan}
          state={state}
        />
      )}
      {['alert', 'indicator', 'strategy'].includes(kind) && (
        <ScriptAlertsPanel
          alerts={alerts}
          busy={busy}
          chart={chart}
          defaults={defaults}
          ensureSaved={ensureSaved}
          load={load}
          setMessage={setMessage}
          run={run}
          runtimeEnabled={rust ? rustEnabled : runtimeEnabled}
          setTargets={setTargets}
          state={state}
          subscriptions={subscriptions}
          targets={targets}
        />
      )}
      {busy && <p role="status">{t('Working…')}</p>}
      {message && <p role="status">{message}</p>}
      {failure && <p role="alert">{failure}</p>}
      {result && <ScriptRunReportPanel kind={kind} result={result} />}
    </section>
  );
}

/**
 * Registers the script editor as a discoverable bottom-panel contribution.
 * @param runtime Current terminal runtime; source remains private to the user.
 * @return Shell feature with an editor command and removable panel.
 */
export function pythonFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.python',
      'Script editor',
      'Indicators, strategies, libraries, market filters and alert conditions.',
      {uiSlots: ['bottom-panel']}
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'python.editor',
        title: 'Open script editor',
        run: () =>
          ctx.commands.execute('shell.showPanel', {
            slot: 'bottom-panel',
            id: 'shell.python',
          }),
      });
      return ctx.slots.contribute('bottom-panel', {
        id: 'shell.python',
        title: 'Script editor',
        order: 20,
        icon: 'code',
        view: () => createElement(PythonEditor, {runtime}),
      });
    },
  };
}
