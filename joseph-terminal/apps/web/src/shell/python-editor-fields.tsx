/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's form fields: the identity fields
 * (script id, name, kind, overlay), the JSON settings fields (default
 * inputs, library pins, other timeframes and symbols), and the strategy
 * simulation fields (initial equity, commission and slippage).
 */

'use client';
import {type Dispatch, type ReactElement, type SetStateAction} from 'react';
import type {ScriptVersion} from '@joseph/contracts';
import {useTranslation} from 'react-i18next';
import {type Kind, type ScriptTab} from './python-editor-model';
import styles from './script-ui.module.css';

/** Props of the identity fields. */
export interface ScriptIdentityFieldsProps {
  /** The declared version's fields, or null for a plain script. */
  declared: ScriptVersion | null;
  /** Role of the active tab. */
  kind: Kind;
  /** Display name of the active tab. */
  name: string;
  /** Whether plots share the price pane. */
  overlay: boolean;
  /** Whether the active tab is Pine. */
  pine: boolean;
  /** Whether the active tab is Rust. */
  rust: boolean;
  /** Saved version the active tab edits, or null. */
  saved: ScriptVersion | null;
  /** Script slug of the active tab. */
  slug: string;
  /** Changes fields of the active tab. */
  update: (patch: Partial<ScriptTab>) => void;
}

/**
 * Renders the identity fields of the active tab.
 * @param props Field values and handler.
 * @return The fields element.
 */
export function ScriptIdentityFields({
  declared,
  kind,
  name,
  overlay,
  pine,
  rust,
  saved,
  slug,
  update,
}: ScriptIdentityFieldsProps): ReactElement {
  const {t} = useTranslation('shell');
  // A Pine or Rust script's name and overlay come from its declaration.
  const declaredName = declared !== null || pine || rust;
  return (
    <div className={styles.fields}>
      <label className={styles.field}>
        {t('Script ID')}
        <input
          className="j-input"
          value={slug}
          disabled={saved !== null}
          onChange={event => void update({slug: event.target.value})}
        />
      </label>
      <label className={styles.field}>
        {t('Name')}
        <input
          className="j-input"
          value={name}
          readOnly={declaredName}
          title={
            pine
              ? t('The declaration statement’s title')
              : rust
                ? t('The module declaration’s title')
                : undefined
          }
          onChange={event => void update({name: event.target.value})}
        />
      </label>
      <label className={styles.field}>
        {t('Kind')}
        <input
          className="j-input"
          readOnly
          value={pine ? `Pine ${kind}` : rust ? `Rust ${kind}` : kind}
        />
      </label>
      <label className="j-check">
        <input
          type="checkbox"
          checked={overlay}
          disabled={declaredName}
          onChange={event => void update({overlay: event.target.checked})}
        />
        {t('Overlay price chart')}
      </label>
    </div>
  );
}

/** Props of the JSON settings fields. */
export interface ScriptSettingsFieldsProps {
  /** The declared version's fields, or null for a plain script. */
  declared: ScriptVersion | null;
  /** Default inputs as JSON text. */
  defaults: string;
  /** Pinned libraries as JSON text. */
  libraries: string;
  /** Whether the active tab is Pine. */
  pine: boolean;
  /** Other timeframes and symbols as JSON text. */
  requests: string;
  /** Whether the active tab is Rust. */
  rust: boolean;
  /** Changes fields of the active tab. */
  update: (patch: Partial<ScriptTab>) => void;
}

/**
 * Renders the JSON settings fields of the active tab.
 * @param props Field values and handler.
 * @return The fields element.
 */
export function ScriptSettingsFields({
  declared,
  defaults,
  libraries,
  pine,
  requests,
  rust,
  update,
}: ScriptSettingsFieldsProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className={styles.fields}>
      {!pine && (
        <label className={styles.field}>
          {t('Default inputs (JSON)')}
          <textarea
            className="j-input"
            value={defaults}
            readOnly={declared !== null}
            onChange={event => void update({defaults: event.target.value})}
            rows={4}
          />
        </label>
      )}
      {/* A Rust guest imports the script SDK alone; the engine refuses
          library pins and cross-symbol requests. */}
      {!rust && (
        <label className={styles.field}>
          {pine
            ? t('Library pins by import path (JSON)')
            : t('Pinned libraries (JSON)')}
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
      )}
      {!pine && !rust && (
        <label className={styles.field}>
          {t('Other timeframes / symbols (JSON)')}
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
  );
}

/** Props of the strategy simulation fields. */
export interface ScriptStrategyFieldsProps {
  /** Commission in basis points per simulated fill. */
  commission: number;
  /** Positive initial simulated cash in quote units. */
  equity: number;
  /** Sets the commission. */
  setCommission: Dispatch<SetStateAction<number>>;
  /** Sets the initial equity. */
  setEquity: Dispatch<SetStateAction<number>>;
  /** Sets the slippage. */
  setSlippage: Dispatch<SetStateAction<number>>;
  /** Adverse slippage in basis points per simulated fill. */
  slippage: number;
}

/**
 * Renders the strategy simulation fields of a Python strategy.
 * @param props Simulation values and setters.
 * @return The fields element.
 */
export function ScriptStrategyFields({
  commission,
  equity,
  setCommission,
  setEquity,
  setSlippage,
  slippage,
}: ScriptStrategyFieldsProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className={styles.toolbar}>
      <label>
        {t('Initial equity')}
        <input
          className="j-input"
          type="number"
          min={1}
          value={equity}
          onChange={event => void setEquity(Number(event.target.value))}
        />
      </label>
      <label>
        {t('Commission (bps)')}
        <input
          className="j-input"
          type="number"
          min={0}
          value={commission}
          onChange={event => void setCommission(Number(event.target.value))}
        />
      </label>
      <label>
        {t('Slippage (bps)')}
        <input
          className="j-input"
          type="number"
          min={0}
          value={slippage}
          onChange={event => void setSlippage(Number(event.target.value))}
        />
      </label>
    </div>
  );
}
