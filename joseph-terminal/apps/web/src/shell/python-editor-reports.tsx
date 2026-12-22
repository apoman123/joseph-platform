/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's report panels: the problems the engine
 * reported for the active source, the report of the last import, the
 * console output of the last run, and the execution report of the last
 * run (provenance, strategy metrics and fills, plot counts).
 */

'use client';
import {type Dispatch, type ReactElement, type SetStateAction} from 'react';
import type {
  ScriptConsole,
  ScriptDiagnostic,
  ScriptResult,
} from '@joseph/contracts';
import {useTranslation} from 'react-i18next';
import type {JumpRequest} from './editor/code-editor';
import {type ImportOutcome, type Kind} from './python-editor-model';
import styles from './script-ui.module.css';

/** Props of the problems panel. */
export interface ScriptProblemsPanelProps {
  /** Problems the engine reported for the active source. */
  diagnostics: ScriptDiagnostic[];
  /** Cursor request sent to the code view. */
  jump: JumpRequest | null;
  /** Sets the cursor request. */
  setJump: Dispatch<SetStateAction<JumpRequest | null>>;
}

/**
 * Renders the problems panel; every problem jumps the cursor to its line.
 * @param props Problems and jump handler.
 * @return The problems section.
 */
export function ScriptProblemsPanel({
  diagnostics,
  jump,
  setJump,
}: ScriptProblemsPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <section className={styles.problems} aria-label={t('Problems')}>
      {diagnostics.map((item, index) => (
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
          {t('{{level}} · Line {{line}}, Col {{column}}: {{message}}', {
            level: item.severity === 'error' ? t('Error') : t('Warning'),
            line: item.line,
            column: item.column,
            message: item.message,
          })}
          {item.code && !item.message.startsWith(item.code)
            ? ` (${item.code})`
            : ''}
        </button>
      ))}
    </section>
  );
}

/** Props of the import report panel. */
export interface ScriptImportReportPanelProps {
  /** What the last import from the editor did. */
  imported: ImportOutcome;
}

/**
 * Renders the report of the last import: one line per script file and per
 * file left out.
 * @param props The import outcome.
 * @return The report section.
 */
export function ScriptImportReportPanel({
  imported,
}: ScriptImportReportPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <section className={styles.problems} aria-label={t('Import report')}>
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
  );
}

/** Props of the console panel. */
export interface ScriptConsolePanelProps {
  /** Output of the last run. */
  scriptConsole: ScriptConsole;
}

/**
 * Renders the console panel with the output of the last run.
 * @param props The console output.
 * @return The console section.
 */
export function ScriptConsolePanel({
  scriptConsole,
}: ScriptConsolePanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <section className={styles.console} aria-label={t('Console')}>
      <pre>{scriptConsole.lines.join('\n')}</pre>
      {scriptConsole.lines.length === 0 && (
        <p className={styles.notice}>{t('The script printed nothing.')}</p>
      )}
      {scriptConsole.truncated && (
        <p className={styles.notice}>
          {t("Output truncated at the runner's line or byte limit.")}
        </p>
      )}
    </section>
  );
}

/** Props of the execution report panel. */
export interface ScriptRunReportPanelProps {
  /** Role of the script that ran. */
  kind: Kind;
  /** The last validated run. */
  result: ScriptResult;
}

/**
 * Renders the execution report: source provenance, the strategy's metrics
 * and fills, and the plot, drawing and preview-condition counts.
 * @param props The run result and role.
 * @return The report section.
 */
export function ScriptRunReportPanel({
  kind,
  result,
}: ScriptRunReportPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <section aria-label={t('Python execution report')}>
      <p>
        {result.data_source} ({result.feed_state}) ·{' '}
        {t('{{count}} closed bars', {count: result.bars_count})} ·{' '}
        {result.complete
          ? t('Complete source window')
          : t('Partial source coverage')}{' '}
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
                <th>{t('Fill bar (UTC)')}</th>
                <th>{t('Effect')}</th>
                <th>{t('Side')}</th>
                <th>{t('Price')}</th>
                <th>{t('Quantity')}</th>
                <th>{t('Fee')}</th>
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
        {t('{{count}} plots', {count: result.plots.length})} ·{' '}
        {t('{{count}} drawings', {count: result.visuals?.length ?? 0})} ·{' '}
        {t('{{count}} preview conditions (not delivered)', {
          count: result.alerts?.length ?? 0,
        })}
      </p>
    </section>
  );
}
