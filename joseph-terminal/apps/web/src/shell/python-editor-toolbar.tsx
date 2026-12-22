/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's toolbars: the document toolbar (new
 * script language and role, `.pine` import, the owned-script catalog and
 * version picker) and the action toolbar (validate, save, archive, run
 * and add to chart).
 */

'use client';
import {
  type Dispatch,
  type ReactElement,
  type RefObject,
  type SetStateAction,
} from 'react';
import {
  type ChartState,
  type PythonCatalog,
  type ScriptInput,
  type ScriptResult,
  type ScriptRun,
  type ScriptVersion,
  type StudyState,
} from '@joseph/contracts';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import type {ScriptLanguage} from './editor/code-editor';
import {attachPython, type PythonState} from './python-state';
import {PYTHON_KINDS, type Kind, type ScriptTab} from './python-editor-model';
import styles from './script-ui.module.css';

/** Props of the editor's document toolbar. */
export interface ScriptEditorToolbarProps {
  /** Opens a saved version in its tab. */
  adopt: (version: ScriptVersion) => void;
  /** Whether an editor action is running. */
  busy: boolean;
  /** Latest owned catalog, or null before loading. */
  catalog: PythonCatalog | null;
  /** Opens a new tab of a role and language. */
  fresh: (role: Kind, language?: ScriptLanguage) => void;
  /** Imports chosen or dropped script files. */
  importFiles: (list: FileList | readonly File[] | null) => void;
  /** Whether an import is running. */
  importing: boolean;
  /** Language chosen for the next new script. */
  newLanguage: ScriptLanguage;
  /** Hidden file input of the `.pine` picker. */
  pineFiles: RefObject<HTMLInputElement | null>;
  /** Runs one editor action, reporting failures. */
  run: (work: () => Promise<void>) => Promise<void>;
  /** Saved version the active tab edits, or null. */
  saved: ScriptVersion | null;
  /** Version number in the version picker. */
  selectedVersion: number;
  /** Sets the language of the next new script. */
  setNewLanguage: Dispatch<SetStateAction<ScriptLanguage>>;
  /** Runtime-local script state (catalog and client). */
  state: PythonState;
  /** Changes fields of the active tab. */
  update: (patch: Partial<ScriptTab>) => void;
}

/**
 * Renders the editor's document toolbar.
 * @param props Toolbar values and handlers.
 * @return Toolbar element.
 */
export function ScriptEditorToolbar({
  adopt,
  busy,
  catalog,
  fresh,
  importFiles,
  importing,
  newLanguage,
  pineFiles,
  run,
  saved,
  selectedVersion,
  setNewLanguage,
  state,
  update,
}: ScriptEditorToolbarProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className={styles.toolbar}>
      <label>
        {t('Language')}{' '}
        <select
          className="j-select"
          aria-label={t('New script language')}
          value={newLanguage}
          onChange={event =>
            void setNewLanguage(
              event.target.value === 'pine'
                ? 'pine'
                : event.target.value === 'rust'
                  ? 'rust'
                  : 'python'
            )
          }
        >
          <option value="python">Python</option>
          <option value="pine">Pine Script v6</option>
          <option value="rust">Rust</option>
        </select>
      </label>
      {PYTHON_KINDS.map(role => (
        <button
          key={role}
          type="button"
          className="j-btn"
          disabled={busy || (newLanguage === 'rust' && role === 'library')}
          title={
            newLanguage === 'rust' && role === 'library'
              ? t('Rust scripts have no library role')
              : undefined
          }
          onClick={() => void fresh(role, newLanguage)}
        >
          {t('New {{role}}', {role})}
        </button>
      ))}
      <button
        type="button"
        className="j-btn"
        disabled={busy || importing}
        title={t('Import .pine files (or drop them on the editor)')}
        onClick={() => pineFiles.current?.click()}
      >
        {t('Import .pine')}
      </button>
      <input
        ref={pineFiles}
        type="file"
        accept=".pine"
        multiple
        hidden
        aria-label={t('Pine files to import')}
        data-testid="pine-import-input"
        onChange={event => void importFiles(event.target.files)}
      />
      <label>
        {t('My scripts')}{' '}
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
          <option value="">{t('Unsaved source')}</option>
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
          {t('Load more scripts')}
        </button>
      )}
      {saved && (
        <>
          <label>
            {t('Version')}{' '}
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
            {t('Load version')}
          </button>
        </>
      )}
    </div>
  );
}

/** Props of the editor's action toolbar. */
export interface ScriptActionBarProps {
  /** Whether an editor action is running. */
  busy: boolean;
  /** Whether the script can run (Pine needs no Python runner). */
  canRun: boolean;
  /** The active chart the run and the study target. */
  chart: ChartState;
  /** Closes a tab, asking first when it has unsaved changes. */
  closeTab: (id: string) => void;
  /** Builds the save request of the active tab. */
  draft: () => ScriptInput;
  /** Returns the saved version, throwing when the tab is dirty. */
  ensureSaved: () => ScriptVersion;
  /** Role of the active tab. */
  kind: Kind;
  /** Reloads the catalog, alerts and subscriptions. */
  load: () => Promise<void>;
  /** The active chart's study of this script, or undefined. */
  onChart: StudyState | undefined;
  /** Whether execution is offline (DEMO without Pine). */
  offline: boolean;
  /** Whether the active tab is Pine. */
  pine: boolean;
  /** Runs one editor action, reporting failures. */
  run: (work: () => Promise<void>) => Promise<void>;
  /** Run request of a version on the active chart. */
  runBody: (version: ScriptVersion) => ScriptRun;
  /** Runtime attaching the study to the chart. */
  runtime: TerminalRuntime;
  /** Saves the active tab as a new immutable version. */
  saveVersion: () => Promise<ScriptVersion>;
  /** Saved version the active tab edits, or null. */
  saved: ScriptVersion | null;
  /** Sets the run report. */
  setResult: Dispatch<SetStateAction<ScriptResult | null>>;
  /** Sets the status message. */
  setMessage: Dispatch<SetStateAction<string | null>>;
  /** Runtime-local script state (client and catalog). */
  state: PythonState;
  /** The active tab. */
  tab: ScriptTab;
  /** Changes fields of the active tab. */
  update: (patch: Partial<ScriptTab>) => void;
  /** Whether the script has plots (strategies, indicators, alerts). */
  visual: boolean;
}

/**
 * Renders the editor's action toolbar: validate, save, archive, run and
 * add to chart.
 * @param props Action values and handlers.
 * @return Toolbar element.
 */
export function ScriptActionBar({
  busy,
  canRun,
  chart,
  closeTab,
  draft,
  ensureSaved,
  kind,
  load,
  onChart,
  offline,
  pine,
  run,
  runBody,
  runtime,
  saveVersion,
  saved,
  setResult,
  setMessage,
  state,
  tab,
  update,
  visual,
}: ScriptActionBarProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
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
              t('Source and dependency pins are valid. No code was executed.')
            );
          })
        }
      >
        {t('Validate')}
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
        {t('Save version')}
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
          {t('Archive source')}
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
            {kind === 'strategy'
              ? t('Run backtest')
              : t('Preview on closed bars')}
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
                    ? t("Updated the chart's study to v{{version}}.", {
                        version: version.version,
                      })
                    : t(
                        'Pinned source added to this chart. New closed bars refresh the study.'
                      )
                );
              })
            }
          >
            {onChart ? t('Update on chart') : t('Add to chart')}
          </button>
        </>
      )}
    </div>
  );
}
