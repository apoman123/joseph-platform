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
import {translate} from '@joseph/i18n';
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
        aria-label={translate('Saved screens', 'features-other')}
        data-testid="screener-setup"
        value={active?.setup_id ?? ''}
        onChange={e => void loadSetup(e.target.value)}
      >
        <option value="">
          {setups.length
            ? translate('Load a saved screen', 'features-other')
            : translate('No saved screens', 'features-other')}
        </option>
        {setups.map(setup => (
          <option key={setup.setup_id} value={setup.setup_id}>
            {setup.name}
          </option>
        ))}
      </select>
      <input
        className="j-input"
        aria-label={translate('Screen name', 'features-other')}
        data-testid="screener-setup-name"
        placeholder={translate('Screen name…', 'features-other')}
        maxLength={64}
        value={setupName}
        onChange={e => void setSetupName(e.target.value)}
      />
      <button
        type="button"
        className="j-btn j-btn--sm"
        data-testid="screener-setup-save"
        disabled={!active && !setupName.trim()}
        title={
          active
            ? translate(
                'Save over the loaded screen (renames it too)',
                'features-other'
              )
            : ''
        }
        onClick={() => void saveSetup(false)}
      >
        {translate('Save', 'features-other')}
      </button>
      <button
        type="button"
        className="j-btn j-btn--sm j-btn--ghost"
        data-testid="screener-setup-save-as"
        disabled={!setupName.trim()}
        onClick={() => void saveSetup(true)}
      >
        {translate('Save as new', 'features-other')}
      </button>
      {active && (
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          data-testid="screener-setup-delete"
          onClick={() => void deleteSetup()}
        >
          {translate('Delete', 'features-other')}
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
        <span className="j-label">
          {translate('Universe', 'features-other')}
        </span>
        <select
          className="j-select"
          aria-label={translate('Universe', 'features-other')}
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
          <option value="venue">{translate('Venue', 'features-other')}</option>
          <option value="preset">
            {translate('Preset list', 'features-other')}
          </option>
          <option value="watchlist">
            {translate('Watchlist', 'features-other')}
          </option>
        </select>
      </label>
      {universe.kind === 'watchlist' && (
        <label className="j-field">
          <span className="j-label">
            {translate('Watchlist', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Watchlist', 'features-other')}
            value={universe.watchlist_id ?? ''}
            onChange={e =>
              void changeUniverse({
                ...universe,
                watchlist_id: e.target.value,
              })
            }
          >
            {!lists.length && (
              <option value="">
                {translate('No watchlists', 'features-other')}
              </option>
            )}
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
          <span className="j-label">
            {translate('Preset list', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Preset list', 'features-other')}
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
            <span className="j-label">
              {translate('Venue', 'features-other')}
            </span>
            <select
              className="j-select"
              aria-label={translate('Venue', 'features-other')}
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
            <span className="j-label">
              {translate('Market', 'features-other')}
            </span>
            <select
              className="j-select"
              aria-label={translate('Market', 'features-other')}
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
                  {translate(t.label, 'features-other')}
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
              aria-label={translate('Symbol search', 'features-other')}
              maxLength={120}
              value={universe.query ?? ''}
              onChange={e =>
                void changeUniverse({...universe, query: e.target.value})
              }
            />
          </label>
          <label className="j-field">
            <span className="j-label">
              {translate('Order', 'features-other')}
            </span>
            <select
              className="j-select"
              aria-label={translate('Order', 'features-other')}
              value={screen.order_by ?? 'symbol'}
              onChange={e =>
                void setScreen({
                  ...screen,
                  order_by: e.target.value as 'symbol' | 'turnover',
                })
              }
            >
              <option value="turnover">
                {translate('Most active first', 'features-other')}
              </option>
              <option value="symbol">
                {translate('By symbol', 'features-other')}
              </option>
            </select>
          </label>
        </>
      )}
      <label
        className="j-field"
        title={translate('The most instruments evaluated', 'features-other')}
      >
        <span className="j-label">
          {translate('Max symbols', 'features-other')}
        </span>
        <input
          className="j-input j-num"
          type="number"
          aria-label={translate('Max symbols', 'features-other')}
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
