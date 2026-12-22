/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's workbench: the outline sidebar that
 * jumps the cursor to a definition, and the lazily loaded code view with
 * the editor's keys.
 */

'use client';
import {
  type Dispatch,
  type ReactElement,
  type SetStateAction,
  Suspense,
  lazy,
} from 'react';
import {DEFAULT_KEYMAP, contextBindings} from '@joseph/terminal-shell';
import {useTranslation} from 'react-i18next';
import {type JumpRequest} from './editor/code-editor';
import {
  type EditorCommand,
  type OutlineEntry,
  editorKeys,
} from './editor/model';
import {type ScriptTab} from './python-editor-model';
import styles from './script-ui.module.css';

/** The code view, loaded on first use so CodeMirror stays out of the first bundle. */
const CodeEditor = lazy(() =>
  import('./editor/code-editor').then(module => ({default: module.CodeEditor}))
);

/** Editor keys from the keymap contract's editor text context. */
const EDITOR_KEYS = editorKeys(contextBindings(DEFAULT_KEYMAP, 'editorText'));

/** Cursor position reported by the code view. */
export interface EditorCursor {
  /** 1-based line. */
  line: number;
  /** 1-based column. */
  column: number;
}

/** Props of the script workbench. */
export interface ScriptWorkbenchProps {
  /** Whether the outline sidebar shows. */
  sidebar: boolean;
  /** Definitions of the active source. */
  outline: OutlineEntry[];
  /** Cursor request sent to the code view. */
  jump: JumpRequest | null;
  /** Sets the cursor request. */
  setJump: Dispatch<SetStateAction<JumpRequest | null>>;
  /** The active tab. */
  tab: ScriptTab;
  /** Source text of the active tab. */
  source: string;
  /** Changes fields of the active tab. */
  update: (patch: Partial<ScriptTab>) => void;
  /** Sets the cursor position. */
  setCursor: Dispatch<SetStateAction<EditorCursor>>;
  /** Runs an editor command the view does not handle itself. */
  command: (id: EditorCommand) => void;
}

/**
 * Renders the script workbench: the outline and the code view.
 * @param props Workbench values and handlers.
 * @return Workbench element.
 */
export function ScriptWorkbench({
  command,
  jump,
  outline,
  setCursor,
  setJump,
  sidebar,
  source,
  tab,
  update,
}: ScriptWorkbenchProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className={styles.workbench} data-sidebar={sidebar}>
      {sidebar && (
        <nav className={styles.outline} aria-label={t('Outline')}>
          {outline.length === 0 && (
            <p className={styles.notice}>{t('No definitions yet.')}</p>
          )}
          {outline.map(entry => (
            <button
              key={`${entry.line}:${entry.name}`}
              type="button"
              className={styles.outlineItem}
              data-depth={entry.depth}
              onClick={() =>
                void setJump({
                  line: entry.line,
                  column: 1,
                  seq: (jump?.seq ?? 0) + 1,
                })
              }
            >
              <span className={styles.outlineKind}>{entry.kind}</span>{' '}
              {entry.name}
            </button>
          ))}
        </nav>
      )}
      <div className={styles.code}>
        <Suspense
          fallback={<p className={styles.notice}>{t('Loading the editor…')}</p>}
        >
          <CodeEditor
            className={styles.codeHost}
            docId={tab.id}
            value={source}
            language={tab.language}
            diagnostics={tab.diagnostics}
            keys={EDITOR_KEYS}
            label={
              tab.language === 'pine'
                ? t('Pine source')
                : tab.language === 'rust'
                  ? t('Rust source')
                  : t('Python source')
            }
            jump={jump}
            onChange={text => void update({source: text})}
            onCursor={(line, column) => void setCursor({line, column})}
            onCommand={command}
          />
        </Suspense>
      </div>
    </div>
  );
}
