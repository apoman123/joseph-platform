/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The screener's control bars: the saved-screens setup
 * bar (load, name, save, save as new, delete) and the universe
 * filters (watchlist, preset list, venue with market type and search,
 * order and max symbols). Pure presentation: every action arrives as
 * a callback.
 */

'use client';
import {
  VENUES,
  VENUE_NAMES,
  type MarketType,
  type ScreenInput,
  type ScreenPreset,
  type ScreenUniverse,
  type ScreenerSetup,
  type Venue,
  type Watchlist,
} from '@joseph/contracts';
import {type Dispatch, type ReactNode, type SetStateAction} from 'react';
import {MARKET_TYPES} from './screen-model';
import styles from './screener.module.css';

/** Props of the setup bar. */
export interface SetupBarProps {
  /** Saved setups. */
  setups: ScreenerSetup[];
  /** Loaded setup, or null. */
  active: ScreenerSetup | null;
  /** Name in the name field. */
  setupName: string;
  /** Replaces the name field. */
  setSetupName: Dispatch<SetStateAction<string>>;
  /** Loads a saved setup. */
  loadSetup: (setupId: string) => void;
  /** Saves the screen, as a new setup or over the loaded one. */
  saveSetup: (asNew: boolean) => Promise<void>;
  /** Deletes the loaded setup. */
  deleteSetup: () => Promise<void>;
}

/**
 * Renders the setup bar.
 * @param props Setups and their callbacks.
 * @return Bar element.
 */
export function SetupBar({
  setups,
  active,
  setupName,
  setSetupName,
  loadSetup,
  saveSetup,
  deleteSetup,
}: SetupBarProps): ReactNode {
  return (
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
  );
}

/** Props of the universe filters. */
export interface UniverseFiltersProps {
  /** Current screen. */
  screen: ScreenInput;
  /** Replaces the screen. */
  setScreen: Dispatch<SetStateAction<ScreenInput>>;
  /** Replaces the universe, marking the screen touched. */
  changeUniverse: (universe: ScreenUniverse) => void;
  /** Watchlists of the user. */
  lists: Watchlist[];
  /** The venue's preset lists. */
  presets: ScreenPreset[];
}

/**
 * Renders the universe filters.
 * @param props Screen, universe callbacks and the lists and presets.
 * @return Filters element.
 */
export function UniverseFilters({
  screen,
  setScreen,
  changeUniverse,
  lists,
  presets,
}: UniverseFiltersProps): ReactNode {
  const universe = screen.universe;
  return (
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
                  market_type: (e.target.value || null) as MarketType | null,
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
  );
}
