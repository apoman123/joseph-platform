/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Indicator picker: the engine's built-in and plugin
 * indicator scripts and the user's own scripts, with search, catalog
 * categories, a language filter (Rust, Python, Pine), a language badge
 * per item and a starred collection. Adding a script appends a study to
 * the chart; the chart's studies are listed under Chart options. Import
 * saves the script files of a chosen folder or file selection, or of files
 * dropped on the dialog, as the user's own scripts: `.py` scripts with the
 * helper packages they import, and `.pine` scripts and libraries
 * (libraries first; files that would add a version to an existing script
 * only when the user agrees).
 */

'use client';
import type {
  CatalogScript,
  ChartState,
  ImportedScript,
  WorkspaceDocument,
} from '@joseph/contracts';
import {
  BookOpen,
  Code2,
  FileCode2,
  FolderOpen,
  Layers,
  Puzzle,
  Search,
  Star,
  Upload,
  X,
} from 'lucide-react';
import {useEffect, useRef, useState, type ReactElement} from 'react';
import {createPortal} from 'react-dom';
import {useTranslation} from 'react-i18next';
import {LayersMenu} from './layers-menu';
import {attachPython, editPython, pythonState} from './python-state';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {
  confirmCollisions,
  prepareImport,
  pythonImportRefusal,
  readImportSelection,
  type SkippedFile,
} from './script-import';
import {
  catalogLanguage,
  catalogStudy,
  groupByCategory,
  languageLabel,
  LANGUAGE_ORDER,
  loadStudyCatalog,
  matchesStudySearch,
  ownedLanguage,
  scriptLanguages,
} from './study-catalog';

/** Workspace panel key storing the user's starred indicator identifiers. */
export const INDICATOR_COLLECTION_KEY = 'shell.indicator-collection';
/** Library sections in navigation order. */
const CATEGORIES = [
  {id: 'builtin', title: 'Built-ins', icon: BookOpen},
  {id: 'plugin', title: 'Plugins', icon: Puzzle},
  {id: 'scripts', title: 'My scripts', icon: Code2},
  {id: 'collection', title: 'My collection', icon: Star},
] as const;
/** Selected library category. */
type Category = (typeof CATEGORIES)[number]['id'];
/** Owned script kinds the library lists; libraries are imported, not listed. */
const LISTED_KINDS: readonly string[] = [
  'indicator',
  'strategy',
  'filter',
  'alert',
];
/** Owned script kinds that can be added to a chart. */
const CHART_KINDS: readonly string[] = ['indicator', 'strategy', 'alert'];

/** What the last import saved, shown under My scripts. */
interface ImportReport {
  /** Outcome per script file. */
  scripts: ImportedScript[];
  /** Files left out by the browser or the engine, with the reason. */
  skipped: SkippedFile[];
}

/**
 * Reads persisted collection identifiers from untrusted workspace panel data.
 * @param workspace Workspace holding the collection.
 * @return Unique indicator identifiers; malformed saved values are ignored.
 */
export function indicatorCollection(workspace: WorkspaceDocument): string[] {
  const raw = (workspace.panels as Record<string, unknown> | undefined)?.[
    INDICATOR_COLLECTION_KEY
  ];
  if (!Array.isArray(raw)) return [];
  return [...new Set(raw.filter((id): id is string => typeof id === 'string'))];
}

/**
 * Renders the toolbar trigger and modal indicator library. The library is
 * also opened by `/` on the chart (`indicators.open`), through the
 * runtime's `indicatorLibrary` flag.
 * @param props Active chart whose indicators are edited.
 * @return Trigger and open dialog, if requested.
 */
export function IndicatorsButton({chart}: {chart: ChartState}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const open = useStore(runtime.indicatorLibrary);
  const setOpen = (value: boolean) => void runtime.indicatorLibrary.set(value);
  const trigger = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="j-btn j-btn--ghost"
        data-testid="indicators-menu"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => void setOpen(true)}
      >
        <Layers size={16} aria-hidden="true" />
        <span>{t('Indicators')}</span>
      </button>
      {open &&
        createPortal(
          <IndicatorLibrary
            chart={chart}
            onClose={() => {
              setOpen(false);
              trigger.current?.focus();
            }}
          />,
          document.body
        )}
    </>
  );
}

/**
 * Renders searchable built-in, custom-plugin and collection lists.
 * @param props Active chart and callback to close and restore trigger focus.
 * @return Modal library with persisted favorites and chart controls.
 */
function IndicatorLibrary({
  chart: requestedChart,
  onClose,
}: {
  chart: ChartState;
  onClose: () => void;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const python = pythonState(runtime);
  const owned = useStore(python.catalog);
  useEffect(() => {
    void python.client.list().then(
      value => void python.catalog.set(value),
      failure => void runtime.notifier.notify(String(failure), 'error')
    );
  }, [runtime, python]);
  const chart =
    workspace.charts.find(item => item.chart_id === requestedChart.chart_id) ??
    requestedChart;
  const favorites = indicatorCollection(workspace);
  const [category, setCategory] = useState<Category>('builtin');
  const [section, setSection] = useState('');
  const [language, setLanguage] = useState('');
  const [query, setQuery] = useState('');
  const [plugins, setPlugins] = useState<readonly CatalogScript[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const [importMenu, setImportMenu] = useState(false);
  const [importing, setImporting] = useState(false);
  const [report, setReport] = useState<ImportReport | null>(null);
  const filesInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const importButton = useRef<HTMLButtonElement>(null);
  const importArea = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    // React's input props lack the directory picker attribute.
    folderInput.current?.setAttribute('webkitdirectory', '');
  }, []);
  const dialog = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const previous = document.activeElement;
    input.current?.focus();
    return () => {
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);
  useEffect(() => {
    let alive = true;
    loadStudyCatalog(runtime).then(
      list => {
        if (alive) {
          setPlugins(list);
          setError(null);
        }
      },
      (failure: unknown) => {
        if (alive) {
          setError(
            failure instanceof Error
              ? failure.message
              : t('Could not load indicators')
          );
        }
      }
    );
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `t` is stable for the shown locale; the effect refetches only on runtime or retry
  }, [runtime, retry]);
  const sections = groupByCategory(
    (plugins ?? []).filter(info => info.origin === category && info.category)
  ).map(([name]) => name);
  // Languages the filter offers: what this category's items provide, plus
  // the languages it can grow. Pine and Rust scripts are owned tenant
  // versions that never enter the catalog, so every catalog-backed category
  // offers Pine (its empty state points at the import path) and My scripts
  // offers Python, Pine and Rust.
  const languages = scriptLanguages(
    (plugins ?? []).filter(info =>
      category === 'collection'
        ? favorites.includes(info.script_id)
        : category === 'scripts'
          ? false
          : info.origin === category
    ),
    category === 'scripts' || category === 'collection'
      ? (owned?.scripts ?? []).filter(script =>
          LISTED_KINDS.includes(script.kind)
        )
      : [],
    category === 'scripts'
      ? (['python', 'pine', 'rust'] as const)
      : LANGUAGE_ORDER
  );
  const matches = (plugins ?? []).filter(info => {
    if (category === 'scripts') return false;
    if (category === 'collection') {
      if (!favorites.includes(info.script_id)) return false;
    } else if (info.origin !== category) return false;
    if (section && category !== 'collection' && info.category !== section) {
      return false;
    }
    if (language && catalogLanguage(info) !== language) return false;
    return (
      matchesStudySearch(info, query) ||
      info.description.toLowerCase().includes(query.trim().toLowerCase())
    );
  });
  // The built-ins and plugins list by section in the dialog's order; the
  // collection keeps the order it was starred in.
  const groups: Array<[string, CatalogScript[]]> =
    category === 'collection' ? [['', matches]] : groupByCategory(matches);
  const onChart = (scriptId: string) =>
    chart.studies.filter(study => study.script_id === scriptId).length;
  const managed = (owned?.scripts ?? []).filter(
    script =>
      LISTED_KINDS.includes(script.kind) &&
      (category === 'scripts' || category === 'collection') &&
      (category !== 'collection' ||
        favorites.includes(`python:${script.script_id}`)) &&
      (!language || ownedLanguage(script) === language) &&
      `${script.name} ${script.script_id} ${script.short_title ?? ''} ${script.category ?? ''} ${script.description ?? ''}`
        .toLowerCase()
        .includes(query.trim().toLowerCase())
  );
  const selectCategory = (next: Category) => {
    setCategory(next);
    setSection('');
    setLanguage('');
    setQuery('');
  };
  // Pine files need no runtime; Python files are left out without it.
  const pythonRefused =
    owned?.runtime_enabled === true
      ? null
      : pythonImportRefusal(runtime.config.demo);
  const importSelection = async (list: FileList | null) => {
    setImportMenu(false);
    if (!list || list.length === 0) return;
    setImporting(true);
    try {
      const selection = await readImportSelection(list);
      const existing = owned?.scripts ?? (await python.client.list()).scripts;
      const prepared = prepareImport(
        selection,
        existing,
        pythonRefused,
        confirmCollisions
      );
      const [first, ...rest] = prepared.files;
      if (!first) {
        setReport({scripts: [], skipped: prepared.skipped});
        selectCategory('scripts');
        runtime.notifier.notify(t('Nothing to import'), 'warning');
        return;
      }
      const result = await python.client.importScripts({
        files: [first, ...rest],
      });
      setReport({
        scripts: result.scripts,
        skipped: [
          ...prepared.skipped,
          ...(result.skipped ?? []).map(row => ({
            path: row.path ?? '',
            reason: row.reason ?? '',
          })),
        ],
      });
      selectCategory('scripts');
      const saved = result.scripts.filter(row => row.status !== 'failed');
      const failed = result.scripts.length - saved.length;
      if (saved.length === 0) {
        runtime.notifier.notify(
          failed
            ? t('No scripts imported: {{count}} failed', {count: failed})
            : t('No script classes found in the selected files'),
          'error'
        );
      } else {
        runtime.notifier.notify(
          (saved.length === 1
            ? t('Imported {{count}} script', {count: saved.length})
            : t('Imported {{count}} scripts', {count: saved.length})) +
            (failed ? `; ${t('{{count}} failed', {count: failed})}` : ''),
          failed ? 'warning' : 'success'
        );
      }
      python.catalog.set(await python.client.list());
    } catch (failure) {
      runtime.notifier.notify(
        failure instanceof Error ? failure.message : String(failure),
        'error'
      );
    } finally {
      setImporting(false);
      if (filesInput.current) filesInput.current.value = '';
      if (folderInput.current) folderInput.current.value = '';
    }
  };
  /**
   * Renders one catalog script with its star and Add button.
   * @param info Catalog script.
   * @return Library entry.
   */
  const renderEntry = (info: CatalogScript): ReactElement => {
    const saved = favorites.includes(info.script_id);
    const count = onChart(info.script_id);
    return (
      <div key={info.script_id} className="indicator-library__entry">
        <button
          type="button"
          className={`j-btn j-btn--ghost j-btn--icon indicator-library__star ${saved ? 'indicator-library__star--saved' : ''}`}
          aria-label={t('Collect {{name}}', {name: info.title})}
          aria-pressed={saved}
          title={t('Save to My collection')}
          onClick={() =>
            void runtime.dispatch({
              type: 'setPanel',
              featureId: INDICATOR_COLLECTION_KEY,
              state: saved
                ? favorites.filter(id => id !== info.script_id)
                : [...favorites, info.script_id],
            })
          }
        >
          <Star
            size={16}
            fill={saved ? 'currentColor' : 'none'}
            aria-hidden="true"
          />
        </button>
        <div className="indicator-library__study">
          <strong
            className="indicator-library__name"
            title={`${info.title} (${info.short_title})`}
          >
            {info.title} <span className="j-muted">{info.short_title}</span>{' '}
            <span className="j-badge indicator-library__badge">
              {languageLabel(catalogLanguage(info))}
            </span>
          </strong>
          <p>
            {[
              info.category,
              info.origin === 'plugin' ? info.package : null,
              count ? t('{{count}} on chart', {count}) : null,
            ]
              .filter(Boolean)
              .join(' · ')}
          </p>
          <p>{info.description}</p>
          <button
            type="button"
            className="j-btn"
            data-testid={`add-study-${info.script_id}`}
            onClick={() =>
              void runtime.dispatch({
                type: 'addStudy',
                chartId: chart.chart_id,
                study: catalogStudy(chart, info),
              })
            }
          >
            {t('Add {{name}}', {name: info.short_title || info.title})}
          </button>
        </div>
      </div>
    );
  };
  const choose = (picker: HTMLInputElement | null) => {
    setImportMenu(false);
    importButton.current?.focus();
    picker?.click();
  };
  return (
    <div
      className="palette-backdrop indicator-library-backdrop"
      onPointerDown={event => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={dialog}
        className="j-dialog indicator-library"
        role="dialog"
        aria-modal="true"
        aria-label={t('Indicators')}
        onDragOver={event => {
          if (event.dataTransfer.types.includes('Files')) {
            event.preventDefault();
          }
        }}
        onDrop={event => {
          if (event.dataTransfer.files.length === 0 || importing) return;
          event.preventDefault();
          void importSelection(event.dataTransfer.files);
        }}
        onPointerDown={event => {
          if (
            importMenu &&
            !(
              event.target instanceof Node &&
              importArea.current?.contains(event.target)
            )
          ) {
            setImportMenu(false);
          }
        }}
        onKeyDown={event => {
          event.stopPropagation();
          if (event.key === 'Escape') {
            event.preventDefault();
            if (importMenu) {
              setImportMenu(false);
              importButton.current?.focus();
            } else onClose();
          }
          if (event.key !== 'Tab') return;
          const nodes = [
            ...(dialog.current?.querySelectorAll<HTMLElement>(
              'button:not(:disabled):not([tabindex="-1"]), input:not([type="file"]), summary, [tabindex="0"]'
            ) ?? []),
          ];
          const first = nodes[0];
          const last = nodes.at(-1);
          if (event.shiftKey && document.activeElement === first) {
            event.preventDefault();
            last?.focus();
          } else if (!event.shiftKey && document.activeElement === last) {
            event.preventDefault();
            first?.focus();
          }
        }}
      >
        <header className="indicator-library__header">
          <div>
            <h2>{t('Indicators')}</h2>
            <p>{t('Find a study for your chart')}</p>
          </div>
          <div className="indicator-library__actions">
            <div ref={importArea} className="indicator-library__import">
              <button
                ref={importButton}
                type="button"
                className="j-btn"
                data-testid="import-scripts"
                aria-haspopup="menu"
                aria-expanded={importMenu}
                disabled={importing}
                title={
                  pythonRefused === null
                    ? t('Import Python (.py) and Pine (.pine) script files')
                    : t('Import Pine (.pine) script files; {{reason}}', {
                        reason: pythonRefused,
                      })
                }
                onClick={() => void setImportMenu(value => !value)}
              >
                <Upload size={16} aria-hidden="true" />
                <span>{t('Import')}</span>
              </button>
              {importMenu && (
                <div className="j-menu indicator-library__import-menu">
                  <div role="menu" aria-label={t('Import scripts')}>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      autoFocus
                      onClick={() => void choose(filesInput.current)}
                    >
                      <FileCode2 size={16} aria-hidden="true" />
                      {t('Choose files…')}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      aria-describedby="import-folder-help"
                      onClick={() => void choose(folderInput.current)}
                    >
                      <FolderOpen size={16} aria-hidden="true" />
                      {t('Choose folder…')}
                    </button>
                  </div>
                  <p
                    id="import-folder-help"
                    className="indicator-library__import-help"
                  >
                    {t(
                      'A folder also brings the helper packages its scripts import. You can also drop .py and .pine files here.'
                    )}
                  </p>
                </div>
              )}
              <input
                ref={filesInput}
                type="file"
                multiple
                accept=".py,.pine"
                hidden
                tabIndex={-1}
                aria-label={t('Script files')}
                data-testid="import-files-input"
                onChange={event =>
                  void importSelection(event.currentTarget.files)
                }
              />
              <input
                ref={folderInput}
                type="file"
                multiple
                hidden
                tabIndex={-1}
                aria-label={t('Script folder')}
                data-testid="import-folder-input"
                onChange={event =>
                  void importSelection(event.currentTarget.files)
                }
              />
            </div>
            <button
              type="button"
              className="j-btn j-btn--ghost j-btn--icon"
              aria-label={t('Close indicators')}
              onClick={onClose}
            >
              <X size={18} aria-hidden="true" />
            </button>
          </div>
        </header>
        <label className="indicator-library__search">
          <Search size={17} aria-hidden="true" />
          <span className="sr-only">{t('Search indicators')}</span>
          <input
            ref={input}
            className="j-input"
            placeholder={t('Search indicators by name or description')}
            value={query}
            onChange={event => void setQuery(event.target.value)}
          />
        </label>
        <div className="indicator-library__body">
          <nav
            className="indicator-library__nav"
            role="tablist"
            aria-label={t('Indicator categories')}
            aria-orientation="vertical"
          >
            {CATEGORIES.map((item, index) => {
              const Icon = item.icon;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  id={`indicator-category-${item.id}`}
                  aria-controls="indicator-results"
                  aria-selected={category === item.id}
                  tabIndex={category === item.id ? 0 : -1}
                  onClick={() => void selectCategory(item.id)}
                  onKeyDown={event => {
                    let next: number;
                    if (
                      event.key === 'ArrowDown' ||
                      event.key === 'ArrowRight'
                    ) {
                      next = (index + 1) % CATEGORIES.length;
                    } else if (
                      event.key === 'ArrowUp' ||
                      event.key === 'ArrowLeft'
                    ) {
                      next =
                        (index + CATEGORIES.length - 1) % CATEGORIES.length;
                    } else return;
                    event.preventDefault();
                    const target = CATEGORIES[next];
                    if (target) {
                      selectCategory(target.id);
                      document
                        .getElementById(`indicator-category-${target.id}`)
                        ?.focus();
                    }
                  }}
                >
                  <Icon size={16} aria-hidden="true" />
                  {t(item.title)}
                  {item.id === 'collection' && <span>{favorites.length}</span>}
                </button>
              );
            })}
          </nav>
          <section
            id="indicator-results"
            className="indicator-library__results"
            role="tabpanel"
            aria-labelledby={`indicator-category-${category}`}
          >
            {importing && (
              <p className="j-notice j-notice--info" role="status">
                {t('Importing scripts…')}
              </p>
            )}
            {report && category === 'scripts' && (
              <ImportResults
                report={report}
                onDismiss={() => void setReport(null)}
              />
            )}
            {(sections.length > 1 || languages.length > 1) && (
              <div className="indicator-library__filters">
                {sections.length > 1 && (
                  <label className="indicator-library__section">
                    <span className="sr-only">{t('Category')}</span>
                    <select
                      className="j-select"
                      aria-label={t('Indicator category')}
                      value={section}
                      onChange={event => void setSection(event.target.value)}
                    >
                      <option value="">{t('All categories')}</option>
                      {sections.map(name => (
                        <option key={name} value={name}>
                          {name}
                        </option>
                      ))}
                    </select>
                  </label>
                )}
                {languages.length > 1 && (
                  <label className="indicator-library__language">
                    <span className="sr-only">{t('Language')}</span>
                    <select
                      className="j-select"
                      aria-label={t('Indicator language')}
                      value={language}
                      onChange={event => void setLanguage(event.target.value)}
                    >
                      <option value="">{t('All languages')}</option>
                      {languages.map(name => (
                        <option key={name} value={name}>
                          {languageLabel(name)}
                        </option>
                      ))}
                    </select>
                  </label>
                )}
              </div>
            )}
            {error ? (
              <div className="j-empty" role="alert">
                <p>{error}</p>
                <button
                  type="button"
                  className="j-btn"
                  onClick={() => void setRetry(value => value + 1)}
                >
                  {t('Retry')}
                </button>
              </div>
            ) : plugins === null ? (
              <p className="j-empty" role="status">
                {t('Loading indicators…')}
              </p>
            ) : matches.length === 0 && managed.length === 0 ? (
              <div className="j-empty">
                <h3>
                  {query || language
                    ? t('No indicators found')
                    : category === 'scripts'
                      ? t('No scripts yet')
                      : category === 'plugin'
                        ? t('No plugins installed')
                        : t('Your collection is empty')}
                </h3>
                <p>
                  {query
                    ? t('Try a different name or description.')
                    : language
                      ? language === 'pine'
                        ? category === 'scripts'
                          ? t(
                              'No Pine scripts yet - import a .pine file or write one in the Pine editor.'
                            )
                          : t(
                              'Built-ins ship as Rust and Python. PineScript runs from your own scripts: import a .pine file or write one in the Pine editor, and it appears under My scripts.'
                            )
                        : language === 'rust' && category === 'scripts'
                          ? t(
                              'No Rust scripts yet - write one in the script editor.'
                            )
                          : t('Try a different language or category.')
                      : category === 'scripts'
                        ? t(
                            'Indicators you write in the script editor or import appear here.'
                          )
                        : category === 'plugin'
                          ? t(
                              'Indicator packages the operator installs appear here.'
                            )
                          : t(
                              'Star an indicator to save it to your collection.'
                            )}
                </p>
              </div>
            ) : (
              groups.map(([group, items]) => (
                <section
                  key={group || 'all'}
                  className="indicator-library__group"
                  aria-label={group || undefined}
                >
                  {group && (
                    <h3 className="indicator-library__group-title">{group}</h3>
                  )}
                  {items.map(info => renderEntry(info))}
                </section>
              ))
            )}
            {managed.map(script => (
              <div
                key={`python:${script.script_id}`}
                className="indicator-library__entry"
              >
                <button
                  type="button"
                  className="j-btn j-btn--ghost j-btn--icon"
                  aria-label={t('Collect {{name}}', {name: script.name})}
                  aria-pressed={favorites.includes(
                    `python:${script.script_id}`
                  )}
                  onClick={() =>
                    void runtime.dispatch({
                      type: 'setPanel',
                      featureId: INDICATOR_COLLECTION_KEY,
                      state: favorites.includes(`python:${script.script_id}`)
                        ? favorites.filter(
                            id => id !== `python:${script.script_id}`
                          )
                        : [...favorites, `python:${script.script_id}`],
                    })
                  }
                >
                  <Star size={16} aria-hidden="true" />
                </button>
                <div className="indicator-library__study">
                  <strong>
                    {script.name}{' '}
                    {script.short_title && (
                      <span className="j-muted">{script.short_title}</span>
                    )}{' '}
                    <span className="j-badge indicator-library__badge">
                      {languageLabel(ownedLanguage(script))}
                    </span>{' '}
                    {script.declared && (
                      <span className="j-badge j-badge--course">
                        {t('Imported')}
                      </span>
                    )}
                  </strong>
                  <p>
                    {[script.kind, script.category, `v${script.version}`]
                      .filter(Boolean)
                      .join(' · ')}
                  </p>
                  {script.description && <p>{script.description}</p>}
                  {CHART_KINDS.includes(script.kind) ? (
                    <button
                      type="button"
                      className="j-btn"
                      disabled={
                        // Rust source runs in the build sandbox's Wasm
                        // runner, not in the Docker runtime.
                        ownedLanguage(script) === 'rust'
                          ? owned?.rust_enabled !== true
                          : owned?.runtime_enabled !== true
                      }
                      onClick={() => void attachPython(runtime, chart, script)}
                    >
                      {t('Add {{name}}', {name: script.name})}
                    </button>
                  ) : (
                    <p className="j-muted">
                      {t('Filter · use it in the screener')}
                    </p>
                  )}
                  <button
                    type="button"
                    className="j-btn"
                    onClick={() => {
                      void editPython(
                        runtime,
                        script.script_id,
                        script.version
                      ).then(
                        onClose,
                        failure =>
                          void runtime.notifier.notify(String(failure), 'error')
                      );
                    }}
                  >
                    {t('Edit source')}
                  </button>
                </div>
              </div>
            ))}
            {category === 'scripts' && owned?.next_offset != null && (
              <button
                className="j-btn"
                onClick={() =>
                  void python.client.list(owned.next_offset ?? 0).then(
                    next =>
                      void python.catalog.set({
                        ...next,
                        scripts: [...owned.scripts, ...next.scripts],
                      }),
                    failure =>
                      void runtime.notifier.notify(String(failure), 'error')
                  )
                }
              >
                {t('Load more scripts')}
              </button>
            )}
            {category === 'scripts' && (
              <button
                type="button"
                className="j-btn"
                onClick={() => {
                  void runtime.commands
                    .execute('python.editor')
                    .catch(() => undefined);
                  onClose();
                }}
              >
                {t('Open script editor')}
              </button>
            )}
          </section>
        </div>
        <details className="indicator-library__options" open>
          <summary>{t('Chart options')}</summary>
          <LayersMenu chart={chart} />
        </details>
      </div>
    </div>
  );
}

/** Badge modifier per import outcome. */
const STATUS_BADGE = {
  created: 'j-badge--bid',
  updated: 'j-badge--course',
  unchanged: 'j-badge--muted',
  failed: 'j-badge--ask',
} as const;

/**
 * Lists what the last import saved: each script with its outcome, then the
 * files left out with the reason.
 * @param props Import outcome and a callback that hides it.
 * @return Results region.
 */
function ImportResults({
  report,
  onDismiss,
}: {
  report: ImportReport;
  onDismiss: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const count = report.scripts.length;
  const skipped = report.skipped.length;
  return (
    <section
      className="indicator-library__import-results"
      aria-label={t('Import results')}
      data-testid="import-results"
    >
      <header>
        <strong>
          {count === 1
            ? t('Import results · {{count}} script', {count})
            : t('Import results · {{count}} scripts', {count})}
        </strong>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          onClick={onDismiss}
        >
          {t('Dismiss')}
        </button>
      </header>
      {count === 0 && (
        <p className="j-muted">
          {t('No indicator, strategy, filter or alert classes were found.')}
        </p>
      )}
      <ul>
        {report.scripts.map(row => (
          <li key={row.path}>
            <span className={`j-badge ${STATUS_BADGE[row.status]}`}>
              {row.status}
            </span>
            <strong>{row.name}</strong>
            <span className="j-muted">
              {[
                row.kind,
                row.version != null ? `v${row.version}` : null,
                row.modules
                  ? row.modules === 1
                    ? t('{{count}} helper module', {count: row.modules})
                    : t('{{count}} helper modules', {count: row.modules})
                  : null,
                row.path,
              ]
                .filter(Boolean)
                .join(' · ')}
            </span>
            {row.error && (
              <p className="indicator-library__import-error">{row.error}</p>
            )}
          </li>
        ))}
      </ul>
      {skipped > 0 && (
        <details>
          <summary>
            {skipped === 1
              ? t('{{count}} file skipped', {count: skipped})
              : t('{{count}} files skipped', {count: skipped})}
          </summary>
          <ul>
            {report.skipped.map(row => (
              <li key={`${row.path}:${row.reason}`}>
                <code>{row.path}</code>{' '}
                <span className="j-muted">{row.reason}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}
