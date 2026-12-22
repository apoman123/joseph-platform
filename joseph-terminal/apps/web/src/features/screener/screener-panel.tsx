/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Screener: pick a universe (a watchlist, a venue's preset
 * list or a venue), add up to 15 indicator or script value columns (or a
 * Pine indicator's Pine Screener plots and alert conditions), filter on
 * any column, and run the screen on the market engine. Results show the
 * fixed price, change, volume and performance columns plus the value
 * columns, sort by any column, hide columns, scroll virtually, and open
 * on the chart; screens are saved per user as setups.
 */

'use client';
import {
  type ScreenColumn,
  type ScreenFilter,
  type ScreenInput,
  type ScreenPreset,
  type ScreenSourceOutputs,
  type ScreenUniverse,
  type ScreenView,
  type ScreenerSetup,
  type ScriptVersion,
  type Timeframe,
  type Watchlist,
  type JsonValue,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {Notice} from '../trading/ui/primitives';
import {ScriptInputs} from '../trading/ui/script-inputs';
import {ResultsPanel} from './screen-results';
import {
  COLUMN_TIMEFRAMES,
  DEFAULT_VIEW,
  FIXED_COLUMNS,
  MAX_COLUMNS,
  MAX_FILTERS,
  columnIdFor,
  columnIds,
  columnLabel,
  defaultScreen,
  migratePresets,
  outputsKey,
  pineColumns,
  pruned,
  sortRows,
} from './screen-model';
import {
  ColumnEditor,
  ColumnPicker,
  FilterEditor,
  inputSpecs,
  type ColumnSource,
} from './screen-editors';
import {SetupBar, UniverseFilters} from './screen-controls';
import {useScreenJob} from './use-screen-job';
import styles from './screener.module.css';

/** Props of the screener panel. */
export interface ScreenerPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
}

/** Persisted screener settings (schema version 1). */
export interface ScreenerSettings {
  /** Earlier filter-script presets, moved to saved setups on load. */
  presets: unknown[];
}

/**
 * Renders the screener panel.
 * @param props Feature context.
 * @return Panel element.
 */
export function ScreenerPanel({ctx}: ScreenerPanelProps): ReactNode {
  const selection = useStore(ctx.selection);
  const {screener, scripts, studies, watchlists} = ctx.clients;
  const [screen, setScreen] = useState<ScreenInput>(() =>
    defaultScreen(ctx.clients.demo ? 'mock' : 'binance')
  );
  const [view, setView] = useState<ScreenView>(DEFAULT_VIEW);
  const [presets, setPresets] = useState<ScreenPreset[]>([]);
  const [lists, setLists] = useState<Watchlist[]>([]);
  const [sources, setSources] = useState<ColumnSource[]>([]);
  const [owned, setOwned] = useState<ScriptVersion[]>([]);
  const [outputs, setOutputs] = useState<Map<string, ScreenSourceOutputs>>(
    () => new Map()
  );
  const [setups, setSetups] = useState<ScreenerSetup[]>([]);
  const [active, setActive] = useState<ScreenerSetup | null>(null);
  const [setupName, setSetupName] = useState('');
  const [picking, setPicking] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [pineTf, setPineTf] = useState<Timeframe>('1d');
  const touched = useRef(false);
  const job = useScreenJob(screener);

  const reloadSetups = useCallback(async () => {
    try {
      setSetups((await screener.listSetups()).setups);
    } catch (err) {
      setLoadError(errorMessage(err));
    }
  }, [screener]);

  useEffect(() => {
    let alive = true;
    Promise.all([
      screener.presets().catch(() => ({presets: [] as ScreenPreset[]})),
      watchlists.list().catch(() => ({watchlists: [] as Watchlist[]})),
      studies.catalog().catch(() => ({scripts: [], failures: []})),
      scripts.list().catch(() => ({scripts: [] as ScriptVersion[]})),
    ]).then(([presetList, watchlistList, catalog, mine]) => {
      if (!alive) return;
      setPresets(presetList.presets);
      setLists(watchlistList.watchlists);
      setOwned(mine.scripts);
      setSources([
        ...catalog.scripts
          .filter(script => script.enabled && script.kind !== 'library')
          .map(script => ({
            script_id: script.script_id,
            title: script.title,
            kind: script.kind,
            group:
              script.origin === 'plugin'
                ? translate('Plugin', 'features-other')
                : translate('Built-in', 'features-other'),
            description: script.description,
          })),
        ...mine.scripts
          .filter(script => script.kind !== 'library')
          .map(script => ({
            script_id: script.script_id,
            version: script.version,
            title: script.name,
            kind: script.kind,
            group:
              script.language === 'pine'
                ? translate('My Pine scripts', 'features-other')
                : translate('My scripts', 'features-other'),
            description: script.description ?? '',
          })),
      ]);
      const [first] = presetList.presets;
      if (first && !touched.current) {
        setScreen(current =>
          current.universe.kind === 'venue'
            ? {...current, universe: {...current.universe, venue: first.venue}}
            : current
        );
      }
    });
    return () => {
      alive = false;
    };
  }, [screener, watchlists, studies, scripts]);

  // Moves the earlier filter-script presets to saved setups once.
  useEffect(() => {
    const stored = ctx.settings.read<ScreenerSettings>({presets: []});
    const legacy = migratePresets(stored.presets);
    if (!Array.isArray(stored.presets) || !stored.presets.length) {
      void reloadSetups();
      return;
    }
    ctx.settings.write<ScreenerSettings>({presets: []});
    void Promise.allSettled(
      legacy.map(input => screener.createSetup(input))
    ).then(() => reloadSetups());
  }, [ctx.settings, screener, reloadSetups]);

  const loadOutputs = useCallback(
    async (scriptId: string, version?: number | null) => {
      const key = outputsKey(scriptId, version);
      if (outputs.has(key)) return outputs.get(key) ?? null;
      try {
        const found = await screener.outputs(scriptId, version ?? undefined);
        setOutputs(current => new Map(current).set(key, found));
        return found;
      } catch {
        return null;
      }
    },
    [screener, outputs]
  );

  // Loads the outputs of every column's script (inputs, plots, conditions).
  useEffect(() => {
    for (const column of screen.columns ?? []) {
      if (!outputs.has(outputsKey(column.script_id, column.version))) {
        void loadOutputs(column.script_id, column.version);
      }
    }
  }, [screen.columns, outputs, loadOutputs]);

  const pins = useMemo(() => job.job?.columns ?? [], [job.job]);
  const allColumns = useMemo(
    () =>
      columnIds(screen).map(id => ({
        id,
        label: columnLabel(screen, id, pins),
      })),
    [screen, pins]
  );
  const shownColumns = useMemo(() => {
    const hidden = new Set(view.hidden ?? []);
    // Columns of the finished screen; edits apply on the next run.
    const ran = job.job ? columnIds(job.job.request) : columnIds(screen);
    const request = job.job?.request ?? screen;
    return ran
      .filter(id => !hidden.has(id))
      .map(id => ({id, label: columnLabel(request, id, pins)}));
  }, [view.hidden, job.job, screen, pins]);
  const rows = useMemo(
    () =>
      sortRows(
        job.job?.rows ?? [],
        view.sort_column ?? null,
        view.sort_descending ?? true
      ),
    [job.job, view.sort_column, view.sort_descending]
  );
  const pineScripts = owned.filter(
    script => script.language === 'pine' && script.kind === 'indicator'
  );
  const mode = view.mode ?? 'standard';
  const pineColumn = (screen.columns ?? [])[0];
  const pineOutputs = pineColumn
    ? outputs.get(outputsKey(pineColumn.script_id, pineColumn.version))
    : undefined;

  /**
   * Replaces the screen, dropping filters of removed columns.
   * @param next New screen.
   */
  function change(next: ScreenInput): void {
    const [screenNext, viewNext] = pruned(next, view);
    setScreen(screenNext);
    setView(viewNext);
  }

  /**
   * Replaces the universe.
   * @param universe New universe.
   */
  function changeUniverse(universe: ScreenUniverse): void {
    touched.current = true;
    setScreen(current => ({...current, universe}));
  }

  /**
   * Adds a value column of a source.
   * @param source Picked source.
   */
  function addColumn(source: ColumnSource): void {
    setPicking(false);
    const columns = screen.columns ?? [];
    if (columns.length >= MAX_COLUMNS) return;
    const id = columnIdFor(
      source.title,
      new Set(columns.map(column => column.column_id))
    );
    change({
      ...screen,
      columns: [
        ...columns,
        {
          column_id: id,
          script_id: source.script_id,
          version: source.version ?? null,
          inputs: {},
          tf: '1d',
        },
      ],
    });
    void loadOutputs(source.script_id, source.version);
  }

  /**
   * Picks the Pine indicator of the Pine Screener.
   * @param scriptId Script id, or empty for none.
   * @param tf Timeframe of its columns.
   * @param inputs Input overrides.
   */
  async function pickPine(
    scriptId: string,
    tf: Timeframe,
    inputs: ScreenColumn['inputs'] = {}
  ): Promise<void> {
    if (!scriptId) {
      change({...screen, columns: []});
      return;
    }
    const script = pineScripts.find(row => row.script_id === scriptId);
    const found = await loadOutputs(scriptId, script?.version);
    if (!found) {
      setNotice(
        translate(
          'The outputs of {{script}} could not be read',
          'features-other',
          {
            script: scriptId,
          }
        )
      );
      return;
    }
    change({...screen, columns: pineColumns(found, tf, inputs)});
  }

  /**
   * Switches between the standard screener and the Pine Screener.
   * @param next Mode.
   */
  function switchMode(next: 'standard' | 'pine'): void {
    if (next === mode) return;
    const [screenNext, viewNext] = pruned(
      {...screen, columns: [], filters: []},
      {...view, mode: next}
    );
    setScreen(screenNext);
    setView(viewNext);
  }

  /**
   * Sorts by a column; the same column again flips the direction.
   * @param column Column id.
   */
  function sortBy(column: string): void {
    setView(current => ({
      ...current,
      sort_column: column,
      sort_descending:
        current.sort_column === column ? !current.sort_descending : true,
    }));
  }

  /**
   * Shows or hides a column.
   * @param column Column id.
   * @param shown Whether it is shown.
   */
  function toggleColumn(column: string, shown: boolean): void {
    setView(current => {
      const hidden = new Set(current.hidden ?? []);
      if (shown) hidden.delete(column);
      else hidden.add(column);
      return {...current, hidden: [...hidden]};
    });
  }

  /**
   * Loads a saved setup.
   * @param setupId Setup id.
   */
  function loadSetup(setupId: string): void {
    const setup = setups.find(row => row.setup_id === setupId);
    if (!setup) return;
    touched.current = true;
    setActive(setup);
    setSetupName(setup.name);
    setScreen(setup.screen);
    setView({...DEFAULT_VIEW, ...setup.view});
  }

  /**
   * Saves the screen: as a new setup, or over the loaded one.
   * @param asNew Whether to create a new setup named by the name field.
   */
  async function saveSetup(asNew: boolean): Promise<void> {
    setNotice(null);
    try {
      const body = {
        name: asNew || !active ? setupName : setupName || active.name,
        screen,
        view,
      };
      const saved =
        asNew || !active
          ? await screener.createSetup(body)
          : await screener.replaceSetup(active.setup_id, {
              ...body,
              revision: active.revision,
            });
      setActive(saved);
      setSetupName(saved.name);
      await reloadSetups();
      setNotice(
        translate('Saved “{{name}}”', 'features-other', {name: saved.name})
      );
    } catch (err) {
      setNotice(
        translate('The setup could not be saved: {{error}}', 'features-other', {
          error: errorMessage(err),
        })
      );
    }
  }

  /** Deletes the loaded setup. */
  async function deleteSetup(): Promise<void> {
    if (!active) return;
    try {
      await screener.removeSetup(active.setup_id);
      setActive(null);
      setSetupName('');
      await reloadSetups();
    } catch (err) {
      setNotice(
        translate(
          'The setup could not be deleted: {{error}}',
          'features-other',
          {error: errorMessage(err)}
        )
      );
    }
  }

  const current = job.job;
  const failed = [...(current?.unavailable ?? []), ...(current?.errors ?? [])];
  return (
    <section
      className="j-panel"
      aria-label={translate('Screener', 'features-other')}
    >
      <header className="j-panel__header">
        <h2>{translate('Screener', 'features-other')}</h2>
        <span className={styles.grow} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">
            {translate('Demo', 'features-other')}
          </span>
        )}
      </header>
      <div className={`j-panel__body ${styles.body}`}>
        <SetupBar
          setups={setups}
          active={active}
          setupName={setupName}
          setSetupName={setSetupName}
          loadSetup={loadSetup}
          saveSetup={saveSetup}
          deleteSetup={deleteSetup}
        />
        {notice && <Notice>{notice}</Notice>}
        {loadError && (
          <Notice tone="danger">
            {translate(
              'Saved screens could not be loaded: {{error}}',
              'features-other',
              {error: loadError}
            )}
          </Notice>
        )}
        <div
          className={styles.modes}
          role="group"
          aria-label={translate('Screener mode', 'features-other')}
        >
          <button
            type="button"
            className="j-btn j-btn--sm"
            aria-pressed={mode === 'standard'}
            data-testid="screener-mode-standard"
            onClick={() => void switchMode('standard')}
          >
            {translate('Screener', 'features-other')}
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm"
            aria-pressed={mode === 'pine'}
            data-testid="screener-mode-pine"
            onClick={() => void switchMode('pine')}
          >
            {translate('Pine Screener', 'features-other')}
          </button>
        </div>
        <UniverseFilters
          screen={screen}
          setScreen={setScreen}
          changeUniverse={changeUniverse}
          lists={lists}
          presets={presets}
        />
        {mode === 'standard' ? (
          <div
            className={styles.conditions}
            aria-label={translate('Columns', 'features-other')}
          >
            {(screen.columns ?? []).map((column, index) => (
              <ColumnEditor
                key={column.column_id}
                index={index}
                column={column}
                outputs={outputs.get(
                  outputsKey(column.script_id, column.version)
                )}
                pin={pins.find(pin => pin.column_id === column.column_id)}
                onChange={next =>
                  void change({
                    ...screen,
                    columns: (screen.columns ?? []).map((c, i) =>
                      i === index ? next : c
                    ),
                  })
                }
                onRemove={() =>
                  void change({
                    ...screen,
                    columns: (screen.columns ?? []).filter(
                      (_, i) => i !== index
                    ),
                  })
                }
              />
            ))}
            {picking ? (
              <ColumnPicker
                sources={sources}
                onPick={addColumn}
                onClose={() => void setPicking(false)}
              />
            ) : (
              <button
                type="button"
                className="j-btn j-btn--sm"
                data-testid="screener-add-column"
                disabled={(screen.columns ?? []).length >= MAX_COLUMNS}
                onClick={() => void setPicking(true)}
              >
                {translate('Add column ({{count}}/{{max}})', 'features-other', {
                  count: (screen.columns ?? []).length,
                  max: MAX_COLUMNS,
                })}
              </button>
            )}
          </div>
        ) : (
          <div
            className={styles.conditions}
            aria-label={translate('Pine Screener', 'features-other')}
          >
            <div className={styles.filters}>
              <label className="j-field">
                <span className="j-label">
                  {translate('Pine indicator', 'features-other')}
                </span>
                <select
                  className="j-select"
                  aria-label={translate('Pine indicator', 'features-other')}
                  data-testid="screener-pine-script"
                  value={pineColumn?.script_id ?? ''}
                  onChange={e => void pickPine(e.target.value, pineTf)}
                >
                  <option value="">
                    {pineScripts.length
                      ? translate(
                          'Pick a saved Pine indicator',
                          'features-other'
                        )
                      : translate('No saved Pine indicators', 'features-other')}
                  </option>
                  {pineScripts.map(script => (
                    <option key={script.script_id} value={script.script_id}>
                      {script.name}
                    </option>
                  ))}
                </select>
              </label>
              <label className="j-field">
                <span className="j-label">
                  {translate('Timeframe', 'features-other')}
                </span>
                <select
                  className="j-select"
                  aria-label={translate('Pine timeframe', 'features-other')}
                  value={pineColumn?.tf ?? pineTf}
                  onChange={e => {
                    const tf = e.target.value as Timeframe;
                    setPineTf(tf);
                    change({
                      ...screen,
                      columns: (screen.columns ?? []).map(column => ({
                        ...column,
                        tf,
                      })),
                    });
                  }}
                >
                  {COLUMN_TIMEFRAMES.map(tf => (
                    <option key={tf} value={tf}>
                      {tf}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            {pineColumn && (
              <>
                <div className={styles.inputs}>
                  <ScriptInputs
                    idPrefix="screener-pine"
                    inputs={inputSpecs(pineOutputs)}
                    values={pineColumn.inputs ?? {}}
                    onChange={(name: string, value: JsonValue) =>
                      void change({
                        ...screen,
                        columns: (screen.columns ?? []).map(column => ({
                          ...column,
                          inputs: {...(column.inputs ?? {}), [name]: value},
                        })),
                      })
                    }
                  />
                </div>
                <p className={styles.hint} data-testid="screener-pine-columns">
                  {translate('Columns:', 'features-other')}{' '}
                  {(screen.columns ?? [])
                    .map(column => column.title || column.column_id)
                    .join(', ') ||
                    translate(
                      'none (no plot shows in the Pine Screener)',
                      'features-other'
                    )}
                </p>
              </>
            )}
          </div>
        )}
        <div
          className={styles.conditions}
          aria-label={translate('Filters', 'features-other')}
        >
          {(screen.filters ?? []).map((rule, index) => (
            <FilterEditor
              key={index}
              index={index}
              rule={rule}
              columns={allColumns}
              onChange={next =>
                void change({
                  ...screen,
                  filters: (screen.filters ?? []).map((r, i) =>
                    i === index ? next : r
                  ),
                })
              }
              onRemove={() =>
                void change({
                  ...screen,
                  filters: (screen.filters ?? []).filter((_, i) => i !== index),
                })
              }
            />
          ))}
          <div className={styles.actions}>
            <button
              type="button"
              className="j-btn j-btn--sm"
              data-testid="screener-add-filter"
              disabled={(screen.filters ?? []).length >= MAX_FILTERS}
              onClick={() => {
                const rule: ScreenFilter = {
                  column:
                    (screen.columns ?? []).at(-1)?.column_id ??
                    FIXED_COLUMNS[0],
                  op: 'above',
                  value: 0,
                };
                change({...screen, filters: [...(screen.filters ?? []), rule]});
              }}
            >
              {translate('Add filter', 'features-other')}
            </button>
            <span className={styles.grow} />
            {job.running ? (
              <button
                type="button"
                className="j-btn j-btn--sm j-btn--ghost"
                data-testid="screener-cancel"
                onClick={() => void job.cancel()}
              >
                {translate('Cancel screen', 'features-other')}
              </button>
            ) : (
              <>
                {failed.length > 0 && (
                  <button
                    type="button"
                    className="j-btn j-btn--sm j-btn--ghost"
                    data-testid="screener-retry"
                    onClick={() => void job.retry()}
                  >
                    {translate('Retry failed ({{count}})', 'features-other', {
                      count: failed.length,
                    })}
                  </button>
                )}
                <button
                  type="button"
                  className="j-btn j-btn--sm j-btn--primary"
                  data-testid="screener-run"
                  onClick={() => void job.start(screen)}
                >
                  {translate('Scan', 'features-other')}
                </button>
              </>
            )}
          </div>
        </div>
        <ResultsPanel
          job={job}
          current={current}
          failed={failed}
          shownColumns={shownColumns}
          rows={rows}
          view={view}
          pins={pins}
          selectedId={selection.instrumentId}
          sortBy={sortBy}
          toggleColumn={toggleColumn}
          onOpen={id => void ctx.select({instrumentId: id})}
        />
      </div>
    </section>
  );
}
