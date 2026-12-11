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
  VENUES,
  VENUE_NAMES,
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
  type Venue,
  type Watchlist,
  type JsonValue,
  type MarketType,
} from '@joseph/contracts';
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
import {EmptyState, Notice} from '../trading/ui/primitives';
import {ScriptInputs} from '../trading/ui/script-inputs';
import {ResultsTable} from './results-table';
import {
  COLUMN_TIMEFRAMES,
  FIXED_COLUMNS,
  MAX_COLUMNS,
  MAX_FILTERS,
  columnIdFor,
  columnIds,
  columnLabel,
  defaultScreen,
  migratePresets,
  pineColumns,
  sortRows,
} from './screen-model';
import {
  ColumnEditor,
  ColumnPicker,
  FilterEditor,
  inputSpecs,
  type ColumnSource,
} from './screen-editors';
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

/** Market types offered for a venue universe. */
const MARKET_TYPES: ReadonlyArray<{value: MarketType | ''; label: string}> = [
  {value: '', label: 'All types'},
  {value: 'perp', label: 'Perpetuals'},
  {value: 'spot', label: 'Spot'},
  {value: 'future', label: 'Futures'},
  {value: 'stock', label: 'Stocks'},
  {value: 'etf', label: 'ETFs'},
];

/** The view a screen starts with. */
const DEFAULT_VIEW: ScreenView = {
  sort_column: null,
  sort_descending: true,
  hidden: [],
  mode: 'standard',
};

/**
 * Returns the cache key of a source's outputs.
 * @param scriptId Script id.
 * @param version Own version, or null.
 * @return Key.
 */
function outputsKey(scriptId: string, version?: number | null): string {
  return `${scriptId}@${version ?? 0}`;
}

/**
 * Drops filters, hidden columns and the sort that read removed columns.
 * @param screen Screen with its new columns.
 * @param view View.
 * @return Screen and view without references to missing columns.
 */
function pruned(
  screen: ScreenInput,
  view: ScreenView
): [ScreenInput, ScreenView] {
  const known = new Set(columnIds(screen));
  const filters = (screen.filters ?? []).filter(
    rule =>
      known.has(rule.column) &&
      (rule.against == null || known.has(rule.against))
  );
  return [
    {...screen, filters},
    {
      ...view,
      hidden: (view.hidden ?? []).filter(id => known.has(id)),
      sort_column:
        view.sort_column && known.has(view.sort_column)
          ? view.sort_column
          : null,
    },
  ];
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
            group: script.origin === 'plugin' ? 'Plugin' : 'Built-in',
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
              script.language === 'pine' ? 'My Pine scripts' : 'My scripts',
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
      setNotice(`The outputs of ${scriptId} could not be read`);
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
      setNotice(`Saved “${saved.name}”`);
    } catch (err) {
      setNotice(`The setup could not be saved: ${errorMessage(err)}`);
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
      setNotice(`The setup could not be deleted: ${errorMessage(err)}`);
    }
  }

  const universe = screen.universe;
  const current = job.job;
  const failed = [...(current?.unavailable ?? []), ...(current?.errors ?? [])];
  return (
    <section className="j-panel" aria-label="Screener">
      <header className="j-panel__header">
        <h2>Screener</h2>
        <span className={styles.grow} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">Demo</span>
        )}
      </header>
      <div className={`j-panel__body ${styles.body}`}>
        <div className={styles.setups}>
          <select
            className="j-select"
            aria-label="Saved screens"
            data-testid="screener-setup"
            value={active?.setup_id ?? ''}
            onChange={e => void loadSetup(e.target.value)}
          >
            <option value="">
              {setups.length ? 'Load a saved screen' : 'No saved screens'}
            </option>
            {setups.map(setup => (
              <option key={setup.setup_id} value={setup.setup_id}>
                {setup.name}
              </option>
            ))}
          </select>
          <input
            className="j-input"
            aria-label="Screen name"
            data-testid="screener-setup-name"
            placeholder="Screen name…"
            maxLength={64}
            value={setupName}
            onChange={e => void setSetupName(e.target.value)}
          />
          <button
            type="button"
            className="j-btn j-btn--sm"
            data-testid="screener-setup-save"
            disabled={!active && !setupName.trim()}
            title={active ? 'Save over the loaded screen (renames it too)' : ''}
            onClick={() => void saveSetup(false)}
          >
            Save
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost"
            data-testid="screener-setup-save-as"
            disabled={!setupName.trim()}
            onClick={() => void saveSetup(true)}
          >
            Save as new
          </button>
          {active && (
            <button
              type="button"
              className="j-btn j-btn--sm j-btn--ghost"
              data-testid="screener-setup-delete"
              onClick={() => void deleteSetup()}
            >
              Delete
            </button>
          )}
        </div>
        {notice && <Notice>{notice}</Notice>}
        {loadError && (
          <Notice tone="danger">
            Saved screens could not be loaded: {loadError}
          </Notice>
        )}
        <div className={styles.modes} role="group" aria-label="Screener mode">
          <button
            type="button"
            className="j-btn j-btn--sm"
            aria-pressed={mode === 'standard'}
            data-testid="screener-mode-standard"
            onClick={() => void switchMode('standard')}
          >
            Screener
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm"
            aria-pressed={mode === 'pine'}
            data-testid="screener-mode-pine"
            onClick={() => void switchMode('pine')}
          >
            Pine Screener
          </button>
        </div>
        <div className={styles.filters}>
          <label className="j-field">
            <span className="j-label">Universe</span>
            <select
              className="j-select"
              aria-label="Universe"
              value={universe.kind}
              onChange={e => {
                const kind = e.target.value as ScreenUniverse['kind'];
                if (kind === 'watchlist') {
                  changeUniverse({
                    kind,
                    watchlist_id: lists[0]?.watchlist_id ?? '',
                  });
                } else if (kind === 'preset') {
                  changeUniverse({
                    kind,
                    preset_id: presets[0]?.preset_id ?? '',
                  });
                } else {
                  changeUniverse({
                    kind,
                    venue: presets[0]?.venue ?? 'mock',
                    market_type: null,
                    query: '',
                  });
                }
              }}
            >
              <option value="venue">Venue</option>
              <option value="preset">Preset list</option>
              <option value="watchlist">Watchlist</option>
            </select>
          </label>
          {universe.kind === 'watchlist' && (
            <label className="j-field">
              <span className="j-label">Watchlist</span>
              <select
                className="j-select"
                aria-label="Watchlist"
                value={universe.watchlist_id ?? ''}
                onChange={e =>
                  void changeUniverse({
                    ...universe,
                    watchlist_id: e.target.value,
                  })
                }
              >
                {!lists.length && <option value="">No watchlists</option>}
                {lists.map(list => (
                  <option key={list.watchlist_id} value={list.watchlist_id}>
                    {list.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          {universe.kind === 'preset' && (
            <label className="j-field">
              <span className="j-label">Preset list</span>
              <select
                className="j-select"
                aria-label="Preset list"
                value={universe.preset_id ?? ''}
                onChange={e =>
                  void changeUniverse({...universe, preset_id: e.target.value})
                }
              >
                {presets.map(preset => (
                  <option key={preset.preset_id} value={preset.preset_id}>
                    {preset.title}
                  </option>
                ))}
              </select>
            </label>
          )}
          {universe.kind === 'venue' && (
            <>
              <label className="j-field">
                <span className="j-label">Venue</span>
                <select
                  className="j-select"
                  aria-label="Venue"
                  value={universe.venue ?? ''}
                  onChange={e =>
                    void changeUniverse({
                      ...universe,
                      venue: e.target.value as Venue,
                    })
                  }
                >
                  {VENUES.map(v => (
                    <option key={v} value={v}>
                      {VENUE_NAMES[v]}
                    </option>
                  ))}
                </select>
              </label>
              <label className="j-field">
                <span className="j-label">Market</span>
                <select
                  className="j-select"
                  aria-label="Market"
                  value={universe.market_type ?? ''}
                  onChange={e =>
                    void changeUniverse({
                      ...universe,
                      market_type: (e.target.value ||
                        null) as MarketType | null,
                    })
                  }
                >
                  {MARKET_TYPES.map(t => (
                    <option key={t.value} value={t.value}>
                      {t.label}
                    </option>
                  ))}
                </select>
              </label>
              <label className="j-field">
                <span className="j-label">Search</span>
                <input
                  className="j-input"
                  aria-label="Symbol search"
                  maxLength={120}
                  value={universe.query ?? ''}
                  onChange={e =>
                    void changeUniverse({...universe, query: e.target.value})
                  }
                />
              </label>
              <label className="j-field">
                <span className="j-label">Order</span>
                <select
                  className="j-select"
                  aria-label="Order"
                  value={screen.order_by ?? 'symbol'}
                  onChange={e =>
                    void setScreen({
                      ...screen,
                      order_by: e.target.value as 'symbol' | 'turnover',
                    })
                  }
                >
                  <option value="turnover">Most active first</option>
                  <option value="symbol">By symbol</option>
                </select>
              </label>
            </>
          )}
          <label className="j-field" title="The most instruments evaluated">
            <span className="j-label">Max symbols</span>
            <input
              className="j-input j-num"
              type="number"
              aria-label="Max symbols"
              min={1}
              max={10000}
              value={screen.max_symbols ?? 500}
              onChange={e => {
                const value = Math.floor(Number(e.target.value));
                if (value >= 1) {
                  setScreen({...screen, max_symbols: Math.min(value, 10000)});
                }
              }}
            />
          </label>
        </div>
        {mode === 'standard' ? (
          <div className={styles.conditions} aria-label="Columns">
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
                Add column ({(screen.columns ?? []).length}/{MAX_COLUMNS})
              </button>
            )}
          </div>
        ) : (
          <div className={styles.conditions} aria-label="Pine Screener">
            <div className={styles.filters}>
              <label className="j-field">
                <span className="j-label">Pine indicator</span>
                <select
                  className="j-select"
                  aria-label="Pine indicator"
                  data-testid="screener-pine-script"
                  value={pineColumn?.script_id ?? ''}
                  onChange={e => void pickPine(e.target.value, pineTf)}
                >
                  <option value="">
                    {pineScripts.length
                      ? 'Pick a saved Pine indicator'
                      : 'No saved Pine indicators'}
                  </option>
                  {pineScripts.map(script => (
                    <option key={script.script_id} value={script.script_id}>
                      {script.name}
                    </option>
                  ))}
                </select>
              </label>
              <label className="j-field">
                <span className="j-label">Timeframe</span>
                <select
                  className="j-select"
                  aria-label="Pine timeframe"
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
                  Columns:{' '}
                  {(screen.columns ?? [])
                    .map(column => column.title || column.column_id)
                    .join(', ') || 'none (no plot shows in the Pine Screener)'}
                </p>
              </>
            )}
          </div>
        )}
        <div className={styles.conditions} aria-label="Filters">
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
              Add filter
            </button>
            <span className={styles.grow} />
            {job.running ? (
              <button
                type="button"
                className="j-btn j-btn--sm j-btn--ghost"
                data-testid="screener-cancel"
                onClick={() => void job.cancel()}
              >
                Cancel screen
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
                    Retry failed ({failed.length})
                  </button>
                )}
                <button
                  type="button"
                  className="j-btn j-btn--sm j-btn--primary"
                  data-testid="screener-run"
                  onClick={() => void job.start(screen)}
                >
                  Scan
                </button>
              </>
            )}
          </div>
        </div>
        {job.error && (
          <Notice tone="danger">The screen failed: {job.error}</Notice>
        )}
        {current && (
          <div className={styles.progress} data-testid="screener-progress">
            <progress
              value={current.scanned ?? 0}
              max={Math.max(current.total ?? 0, 1)}
              aria-label="Screen progress"
            />
            <span>
              {current.status} · {current.scanned ?? 0}/{current.total ?? 0}{' '}
              scanned of {current.universe_count ?? 0} ·{' '}
              {(current.rows ?? []).length} rows · {current.excluded ?? 0}{' '}
              filtered out · {(current.unavailable ?? []).length} unavailable
              {(current.errors ?? []).length
                ? ` · ${(current.errors ?? []).length} errors`
                : ''}
            </span>
            {current.error && <Notice tone="danger">{current.error}</Notice>}
          </div>
        )}
        {!current ? (
          <EmptyState title="Build a screen">
            Pick a universe, add indicator or script columns and filters on any
            column, then scan. Screens run on the market engine; nothing is
            inferred in the browser.
          </EmptyState>
        ) : (
          <>
            <details className={styles.columnMenu}>
              <summary data-testid="screener-columns-menu">
                Columns ({shownColumns.length} shown)
              </summary>
              <div className={styles.columnList}>
                {columnIds(current.request).map(id => (
                  <label key={id} className="j-check">
                    <input
                      type="checkbox"
                      data-testid={`screener-show-${id}`}
                      checked={!(view.hidden ?? []).includes(id)}
                      onChange={e => void toggleColumn(id, e.target.checked)}
                    />
                    {columnLabel(current.request, id, pins)}
                  </label>
                ))}
              </div>
            </details>
            <ResultsTable
              rows={rows}
              columns={shownColumns}
              sortColumn={view.sort_column ?? null}
              sortDescending={view.sort_descending ?? true}
              selected={selection.instrumentId}
              onSort={sortBy}
              onOpen={id => void ctx.select({instrumentId: id})}
            />
            {!job.running && rows.length === 0 && (
              <p className={styles.footnote}>
                No instrument passed every filter.
              </p>
            )}
            {failed.length > 0 && (
              <details className={styles.unavailable}>
                <summary>
                  {(current.unavailable ?? []).length} unavailable ·{' '}
                  {(current.errors ?? []).length} errors
                </summary>
                <ul className={styles.reasons}>
                  {(current.unavailable ?? []).map(row => (
                    <li key={`u-${row.instrument_id}`}>
                      <strong>{row.instrument_id}</strong>: missing data —{' '}
                      {row.error}
                    </li>
                  ))}
                  {(current.errors ?? []).map(row => (
                    <li key={`e-${row.instrument_id}`}>
                      <strong>{row.instrument_id}</strong>: error — {row.error}
                    </li>
                  ))}
                </ul>
              </details>
            )}
            <p className={styles.footnote}>
              Fixed columns come from daily bars; value columns from each script
              on its own timeframe. Missing data is listed as unavailable, never
              as a match.
            </p>
          </>
        )}
      </div>
    </section>
  );
}
