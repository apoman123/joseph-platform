/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The multi-backtest instrument picker: cross-venue symbol
 * search with market-group tabs and a venue filter, preset- and user-group
 * chips whose members fold into the selection (top-N chips carry a cap
 * control and a resolution timestamp), a watchlist import and the
 * removable selection list.
 */

'use client';
import {
  VENUE_NAMES,
  type Instrument,
  type Venue,
  type Watchlist,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, useRef, useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {
  GROUP_VENUES,
  MARKET_GROUPS,
  marketGroupOf,
  type MarketGroup,
} from '../../shell/markets';
import {errorMessage} from '../trading/ui/hooks';
import {instrumentsOf} from '../watchlist/sections';
import type {MultiStore} from './multi-store';
import styles from './multi.module.css';

/** Props of the picker. */
export interface InstrumentPickerProps {
  /** Feature context; its clients answer the searches. */
  ctx: WebFeatureContext;
  /** Feature store; the selection lives there. */
  store: MultiStore;
}

/** Debounce of the symbol search, like the shell's instrument search. */
const SEARCH_DEBOUNCE_MS = 150;

/** Maximum search results kept. */
const MAX_RESULTS = 100;

/**
 * Formats a resolution stamp for the chip label.
 * @param ms UTC epoch milliseconds.
 * @return `YYYY-MM-DD HH:mm` UTC text.
 */
function stampText(ms: number): string {
  return `${new Date(ms).toISOString().slice(0, 16).replace('T', ' ')} UTC`;
}

/**
 * Renders the instrument picker.
 * @param props Context and store.
 * @return Picker element.
 */
export function InstrumentPicker({
  ctx,
  store,
}: InstrumentPickerProps): ReactNode {
  const state = useStore(store.state);
  const [group, setGroup] = useState<MarketGroup | 'all'>('all');
  const [venue, setVenue] = useState<Venue | 'all'>('all');
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<readonly Instrument[] | null>(null);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [lists, setLists] = useState<readonly Watchlist[] | null>(null);
  const [listsError, setListsError] = useState<string | null>(null);
  // The selection ranks the search but must not refetch on every toggle.
  const selection = useRef(state.selection);
  selection.current = state.selection;
  useEffect(() => {
    void store.loadGroups();
  }, [store]);
  // Symbol search on the engine, 150 ms after typing pauses.
  useEffect(() => {
    let alive = true;
    const timer = setTimeout(() => {
      ctx.clients.market
        .listInstruments({
          venue: venue === 'all' ? undefined : venue,
          q: query.trim() || undefined,
          limit: MAX_RESULTS,
          prefer: selection.current,
        })
        .then(
          list => {
            if (!alive) return;
            setResults(
              list.instruments.filter(
                instrument =>
                  group === 'all' || marketGroupOf(instrument) === group
              )
            );
            setSearchError(null);
          },
          (err: unknown) => {
            if (!alive) return;
            setResults([]);
            setSearchError(errorMessage(err));
          }
        );
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [ctx.clients.market, query, venue, group]);
  // The venues the filter offers: the group's own, plus the demo venue.
  const groupVenues: readonly Venue[] =
    group === 'all' ? [] : (GROUP_VENUES[group] as readonly Venue[]);
  const venueOptions: Venue[] = [...groupVenues];
  if (ctx.clients.demo && !venueOptions.includes('mock')) {
    venueOptions.push('mock');
  }
  const chips =
    state.groups === null
      ? []
      : [
          ...state.groups.presets.map(preset => ({
            id: preset.group_id,
            name: preset.name,
            description: preset.description,
            topNRule: preset.rule_kind === 'top_n_by_market_cap',
          })),
          ...state.groups.user_groups.map(userGroup => ({
            id: userGroup.group_id,
            name: userGroup.name,
            description: userGroup.description,
            topNRule: false,
          })),
        ];
  // Loads the saved watchlists behind the import menu. Every load clears
  // the previous error first; a rejection is a visible error state with a
  // retry button, never an eternal loading entry.
  const loadLists = () => {
    setListsError(null);
    ctx.clients.watchlists.list().then(
      list => {
        setLists(list.watchlists);
      },
      (err: unknown) => {
        setListsError(errorMessage(err));
      }
    );
  };
  const openImport = () => {
    const next = !importOpen;
    setImportOpen(next);
    if (next && lists === null) {
      loadLists();
    }
  };
  return (
    <section
      className={styles.section}
      aria-label={translate('Instrument picker', 'features-other')}
      data-testid="multi-picker"
    >
      <div
        className={styles.tabs}
        role="tablist"
        aria-label={translate('Market groups', 'features-other')}
      >
        {MARKET_GROUPS.map(entry => (
          <button
            key={entry.id}
            type="button"
            role="tab"
            aria-selected={group === entry.id}
            className="j-btn j-btn--ghost j-btn--sm"
            data-testid={`picker-group-${entry.id}`}
            onClick={() => {
              setGroup(entry.id);
              setVenue('all');
            }}
          >
            {entry.label}
          </button>
        ))}
      </div>
      <div className={styles.row}>
        <label className="j-field">
          <span className="j-label">
            {translate('Venue', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Venue', 'features-other')}
            data-testid="picker-venue"
            value={venue}
            onChange={event =>
              void setVenue(event.target.value as Venue | 'all')
            }
          >
            <option value="all">
              {translate('All venues', 'features-other')}
            </option>
            {venueOptions.map(option => (
              <option key={option} value={option}>
                {VENUE_NAMES[option]}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">
            {translate('Search', 'features-other')}
          </span>
          <input
            className="j-input"
            aria-label={translate('Search instruments', 'features-other')}
            placeholder={translate('Symbol, coin or name', 'features-other')}
            value={query}
            onChange={event => void setQuery(event.target.value)}
          />
        </label>
      </div>
      {searchError !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="picker-search-error"
        >
          {searchError}
        </p>
      )}
      <ul className={styles.results} data-testid="picker-results">
        {results?.map(instrument => {
          const selected = state.selection.includes(instrument.instrument_id);
          return (
            <li
              key={instrument.instrument_id}
              data-testid={`picker-result-${instrument.instrument_id}`}
            >
              <label className={styles.resultRow}>
                <input
                  type="checkbox"
                  checked={selected}
                  aria-label={translate(
                    'Select {{instrument}}',
                    'features-other',
                    {
                      instrument: instrument.instrument_id,
                    }
                  )}
                  data-testid={`picker-check-${instrument.instrument_id}`}
                  onChange={() =>
                    void store.toggleInstrument(instrument.instrument_id)
                  }
                />
                <span className={styles.resultSymbol}>
                  {instrument.display_symbol}
                </span>
                <span className="j-badge">
                  {VENUE_NAMES[instrument.key.venue]}
                </span>
                <span className="j-muted">{instrument.instrument_id}</span>
              </label>
            </li>
          );
        })}
        {results !== null && results.length === 0 && (
          <li className="j-muted" data-testid="picker-no-results">
            {query.trim()
              ? translate(
                  'No instruments match “{{query}}”.',
                  'features-other',
                  {
                    query,
                  }
                )
              : translate('No instruments in this group.', 'features-other')}
          </li>
        )}
      </ul>
      <div
        className={styles.chips}
        role="group"
        aria-label={translate('Instrument groups', 'features-other')}
        data-testid="picker-chips"
      >
        {state.groups === null ? (
          <span className="j-muted">
            {translate('Loading groups…', 'features-other')}
          </span>
        ) : (
          chips.map(chip => {
            const resolved = state.resolutions[chip.id];
            return (
              <span key={chip.id} className={styles.chip}>
                <button
                  type="button"
                  className="j-btn j-btn--sm"
                  title={chip.description}
                  data-testid={`group-chip-${chip.id}`}
                  onClick={() => void store.resolveChip(chip.id)}
                >
                  {chip.name}
                </button>
                {chip.topNRule && (
                  <label className={styles.topN}>
                    <span className="sr-only">
                      {translate('Top N membership cap', 'features-other')}
                    </span>
                    <input
                      className="j-input j-tabular"
                      type="number"
                      min={1}
                      aria-label={translate(
                        'Top N membership cap',
                        'features-other'
                      )}
                      data-testid="group-top-n"
                      value={state.topN ?? ''}
                      onChange={event =>
                        void store.setTopN(
                          event.target.value === ''
                            ? null
                            : Number(event.target.value)
                        )
                      }
                    />
                  </label>
                )}
                {resolved !== undefined && (
                  <span
                    className="j-muted"
                    data-testid={`group-resolved-${chip.id}`}
                  >
                    {translate(
                      '{{count}} instruments · resolved {{stamp}}',
                      'features-other',
                      {
                        count: resolved.count,
                        stamp: stampText(resolved.resolvedAtMs),
                      }
                    )}
                  </span>
                )}
              </span>
            );
          })
        )}
      </div>
      {state.pickerError !== null && (
        <p className="j-field__error" role="alert" data-testid="picker-error">
          {state.pickerError}
        </p>
      )}
      <div className={styles.importRow}>
        <button
          type="button"
          className="j-btn j-btn--sm"
          aria-expanded={importOpen}
          data-testid="watchlist-import-toggle"
          onClick={openImport}
        >
          {translate('Import from watchlist', 'features-other')}
        </button>
        {importOpen && (
          <ul className={styles.importMenu} data-testid="watchlist-import-menu">
            {listsError !== null ? (
              <li>
                <p
                  className="j-field__error"
                  role="alert"
                  data-testid="watchlist-import-error"
                >
                  {listsError}
                </p>
                <button
                  type="button"
                  className="j-btn j-btn--ghost j-btn--sm"
                  data-testid="watchlist-import-retry"
                  onClick={loadLists}
                >
                  {translate('Retry', 'features-other')}
                </button>
              </li>
            ) : lists === null ? (
              <li className="j-muted">
                {translate('Loading…', 'features-other')}
              </li>
            ) : lists.length === 0 ? (
              <li className="j-muted">
                {translate('No saved watchlists.', 'features-other')}
              </li>
            ) : (
              lists.map(list => (
                <li key={list.watchlist_id}>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--sm"
                    data-testid={`watchlist-import-${list.watchlist_id}`}
                    onClick={() =>
                      void store.importWatchlist(list.watchlist_id)
                    }
                  >
                    {list.name} ({instrumentsOf(list).length})
                  </button>
                </li>
              ))
            )}
          </ul>
        )}
      </div>
      <div data-testid="picker-selection">
        <div className={styles.selectionHead}>
          <strong>
            {translate('Selected', 'features-other')}{' '}
            <span data-testid="picker-selection-count">
              {state.selection.length}
            </span>
          </strong>
          {state.selection.length > 0 && (
            <button
              type="button"
              className="j-btn j-btn--ghost j-btn--sm"
              data-testid="selection-clear"
              onClick={store.clearSelection}
            >
              {translate('Clear all', 'features-other')}
            </button>
          )}
        </div>
        <ul className={styles.selection}>
          {state.selection.map(instrumentId => (
            <li
              key={instrumentId}
              data-testid={`selection-row-${instrumentId}`}
            >
              <span className={styles.selectionId}>{instrumentId}</span>
              <button
                type="button"
                className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                aria-label={translate(
                  'Remove {{instrument}}',
                  'features-other',
                  {
                    instrument: instrumentId,
                  }
                )}
                data-testid={`selection-remove-${instrumentId}`}
                onClick={() => void store.removeInstrument(instrumentId)}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}
