/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's code view: CodeMirror 6 with line
 * numbers, the active line, bracket matching, auto-indent, comment toggling,
 * completion, Python, Pine or Rust highlighting in the Terminal's theme
 * colors, and error marks (gutter and underline) from server diagnostics.
 * Its keys come from the keymap contract's `editorText` focus context. The
 * shell loads this module lazily, so CodeMirror stays out of the first
 * bundle.
 */

'use client';
import {autocompletion, closeBrackets} from '@codemirror/autocomplete';
import {
  defaultKeymap,
  history,
  historyKeymap,
  indentLess,
  indentMore,
  insertNewlineAndIndent,
  insertTab,
  toggleComment,
} from '@codemirror/commands';
import {rust} from '@codemirror/lang-rust';
import {pythonLanguage, python} from '@codemirror/lang-python';
import {
  HighlightStyle,
  bracketMatching,
  indentOnInput,
  indentUnit,
  syntaxHighlighting,
} from '@codemirror/language';
import {lintGutter, setDiagnostics, type Diagnostic} from '@codemirror/lint';
import {Compartment, EditorState, type Extension} from '@codemirror/state';
import {
  EditorView,
  drawSelection,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  type Command,
  type KeyBinding,
} from '@codemirror/view';
import type {ScriptDiagnostic} from '@joseph/contracts';
import {tags} from '@lezer/highlight';
import {useEffect, useRef, type ReactElement} from 'react';
import {pine} from './pine-language';
import {josephScriptCompletions} from './python-api';
import {diagnosticRange, type EditorCommand, type EditorKey} from './model';

/** Source language of an editor tab. */
export type ScriptLanguage = 'python' | 'pine' | 'rust';

/** A request to move the cursor; a new `seq` moves it again. */
export interface JumpRequest {
  /** 1-based line. */
  line: number;
  /** 1-based column. */
  column: number;
  /** Increases on every request. */
  seq: number;
}

/** Properties of the code view. */
export interface CodeEditorProps {
  /** Identity of the open document; each keeps its own undo history. */
  docId: string;
  /** Current text; a different value from outside replaces the document. */
  value: string;
  /** Language of the document. */
  language: ScriptLanguage;
  /** Server diagnostics to mark. */
  diagnostics: readonly ScriptDiagnostic[];
  /** Keys from the keymap contract, innermost first. */
  keys: readonly EditorKey[];
  /** Accessible name of the text area, such as `Python source`. */
  label: string;
  /** Whether the text is read-only. */
  readOnly?: boolean;
  /** Class of the host element. */
  className?: string;
  /** Cursor request. */
  jump: JumpRequest | null;
  /**
   * Receives every edit.
   * @param text New document text.
   */
  onChange(text: string): void;
  /**
   * Receives cursor moves.
   * @param line 1-based line.
   * @param column 1-based column.
   */
  onCursor(line: number, column: number): void;
  /**
   * Runs an editor command the view does not handle itself (run, save,
   * close tab, toggle the side bar).
   * @param command Command id.
   */
  onCommand(command: EditorCommand): void;
}

/** Highlight colors from the Terminal's theme tokens (light and dark). */
const HIGHLIGHT = HighlightStyle.define([
  {
    tag: [tags.keyword, tags.controlKeyword, tags.definitionKeyword],
    color: 'var(--course)',
  },
  {tag: [tags.string, tags.special(tags.string)], color: 'var(--bid)'},
  {
    tag: [tags.number, tags.bool, tags.null, tags.color],
    color: 'var(--sodium)',
  },
  {
    tag: [tags.comment, tags.lineComment, tags.blockComment],
    color: 'var(--haze-dim)',
    fontStyle: 'italic',
  },
  {tag: tags.meta, color: 'var(--replay)'},
  {
    tag: [tags.function(tags.variableName), tags.function(tags.propertyName)],
    color: 'var(--info)',
  },
  {
    tag: [tags.definition(tags.className), tags.className, tags.typeName],
    color: 'var(--replay)',
  },
  {
    tag: [tags.standard(tags.variableName), tags.self],
    color: 'var(--info)',
    fontStyle: 'italic',
  },
  {
    tag: [tags.constant(tags.variableName), tags.namespace],
    color: 'var(--sodium)',
  },
  {tag: tags.operator, color: 'var(--haze)'},
  {tag: tags.invalid, color: 'var(--ask)'},
]);

/** Editor chrome in the Terminal's theme tokens. */
const THEME = EditorView.theme({
  '&': {
    backgroundColor: 'var(--abyss)',
    color: 'var(--chalk)',
    fontSize: 'var(--text-sm)',
    height: '100%',
  },
  '.cm-scroller': {
    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
    lineHeight: '1.5',
  },
  '.cm-content': {caretColor: 'var(--chalk)'},
  '.cm-cursor, .cm-dropCursor': {borderLeftColor: 'var(--chalk)'},
  '&.cm-focused': {outline: '1px solid var(--focus-ring)'},
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection':
    {backgroundColor: 'var(--course-soft)'},
  '.cm-gutters': {
    backgroundColor: 'var(--hull)',
    borderRight: '1px solid var(--fathom-soft)',
    color: 'var(--haze-dim)',
  },
  '.cm-activeLine': {backgroundColor: 'var(--swell)'},
  '.cm-activeLineGutter': {
    backgroundColor: 'var(--swell)',
    color: 'var(--chalk)',
  },
  '&.cm-focused .cm-matchingBracket': {
    backgroundColor: 'var(--info)',
    color: 'var(--abyss)',
  },
  '.cm-nonmatchingBracket': {color: 'var(--ask)'},
  '.cm-tooltip': {
    backgroundColor: 'var(--hull)',
    border: '1px solid var(--fathom)',
    color: 'var(--chalk)',
  },
  '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
    backgroundColor: 'var(--swell-strong)',
    color: 'var(--chalk)',
  },
  '.cm-completionDetail': {color: 'var(--haze-dim)'},
  '.cm-lintRange-error': {
    backgroundImage: 'none',
    textDecoration: 'underline wavy var(--ask)',
    textUnderlineOffset: '3px',
  },
  '.cm-lintRange-warning': {
    backgroundImage: 'none',
    textDecoration: 'underline wavy var(--sodium)',
  },
  '.cm-lint-marker-error': {content: 'none'},
});

/**
 * Returns the language extensions of a document.
 * @param language Source language.
 * @return Highlighting, indentation, comments and completion.
 */
function languageExtension(language: ScriptLanguage): Extension {
  if (language === 'pine') return [pine(), indentUnit.of('    ')];
  if (language === 'rust') return [rust(), indentUnit.of('    ')];
  return [
    python(),
    pythonLanguage.data.of({autocomplete: josephScriptCompletions}),
    indentUnit.of('    '),
  ];
}

/**
 * Maps server diagnostics to CodeMirror diagnostics of a document.
 * @param state Editor state.
 * @param diagnostics Server diagnostics.
 * @return Lint diagnostics, ranges clamped to the document.
 */
function lintDiagnostics(
  state: EditorState,
  diagnostics: readonly ScriptDiagnostic[]
): Diagnostic[] {
  return diagnostics.map(item => {
    const range = diagnosticRange(state.doc, item);
    return {
      ...range,
      severity: item.severity,
      message: item.message,
      source: item.code ?? undefined,
    };
  });
}

/**
 * Renders the code view of the active script tab.
 * @param props Document, language, diagnostics, keys and callbacks.
 * @return The editor host element.
 */
export function CodeEditor(props: CodeEditorProps): ReactElement {
  const host = useRef<HTMLDivElement | null>(null);
  const view = useRef<EditorView | null>(null);
  const latest = useRef(props);
  latest.current = props;
  const states = useRef(new Map<string, EditorState>());
  const shownDoc = useRef<string | null>(null);
  const language = useRef(new Compartment());
  const editable = useRef(new Compartment());

  /**
   * Creates the state of a document.
   * @param text Initial text.
   * @return The state with every editing extension.
   */
  function createState(text: string): EditorState {
    const {keys, label, readOnly} = latest.current;
    const commands: Partial<Record<EditorCommand, Command>> = {
      'editor.indent': target =>
        target.state.selection.ranges.some(range => !range.empty)
          ? indentMore(target)
          : insertTab(target),
      'editor.outdent': indentLess,
      'editor.newline': insertNewlineAndIndent,
      'editor.comment.toggle': toggleComment,
    };
    const contractKeys: KeyBinding[] = keys.map(({key, command}) => ({
      key,
      preventDefault: true,
      run:
        commands[command] ??
        (() => {
          latest.current.onCommand(command);
          return true;
        }),
    }));
    return EditorState.create({
      doc: text,
      extensions: [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        drawSelection(),
        history(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        autocompletion(),
        lintGutter(),
        syntaxHighlighting(HIGHLIGHT),
        THEME,
        language.current.of(languageExtension(latest.current.language)),
        editable.current.of(EditorState.readOnly.of(readOnly === true)),
        keymap.of([...contractKeys, ...historyKeymap, ...defaultKeymap]),
        EditorView.contentAttributes.of({
          'aria-label': label,
          'data-testid': 'script-source',
        }),
        EditorView.updateListener.of(update => {
          if (update.docChanged) {
            latest.current.onChange(update.state.doc.toString());
          }
          if (update.selectionSet || update.docChanged) {
            const head = update.state.selection.main.head;
            const line = update.state.doc.lineAt(head);
            latest.current.onCursor(line.number, head - line.from + 1);
          }
        }),
      ],
    });
  }

  // Creates the view once; documents swap states in and out of it.
  useEffect(() => {
    if (!host.current) return;
    const created = new EditorView({
      state: createState(latest.current.value),
      parent: host.current,
    });
    view.current = created;
    shownDoc.current = latest.current.docId;
    return () => {
      created.destroy();
      view.current = null;
    };
    // The view is created once; later props flow through the effects below.
  }, []);

  // Switches documents, keeping each one's state (undo history included).
  useEffect(() => {
    const current = view.current;
    if (!current || shownDoc.current === props.docId) return;
    if (shownDoc.current !== null) {
      states.current.set(shownDoc.current, current.state);
    }
    const saved = states.current.get(props.docId);
    current.setState(
      saved && saved.doc.toString() === props.value
        ? saved
        : createState(props.value)
    );
    shownDoc.current = props.docId;
    // createState reads the latest props through a ref.
  }, [props.docId, props.value]);

  // Replaces the text when it changed outside the editor.
  useEffect(() => {
    const current = view.current;
    if (!current || current.state.doc.toString() === props.value) return;
    current.dispatch({
      changes: {from: 0, to: current.state.doc.length, insert: props.value},
    });
  }, [props.value]);

  useEffect(() => {
    view.current?.dispatch({
      effects: [
        language.current.reconfigure(languageExtension(props.language)),
        editable.current.reconfigure(
          EditorState.readOnly.of(props.readOnly === true)
        ),
      ],
    });
  }, [props.language, props.readOnly, props.docId]);

  useEffect(() => {
    const current = view.current;
    if (!current) return;
    current.dispatch(
      setDiagnostics(
        current.state,
        lintDiagnostics(current.state, props.diagnostics)
      )
    );
  }, [props.diagnostics, props.docId]);

  useEffect(() => {
    const current = view.current;
    if (!current || !props.jump) return;
    const doc = current.state.doc;
    const line = doc.line(Math.min(Math.max(1, props.jump.line), doc.lines));
    const anchor =
      line.from + Math.min(Math.max(0, props.jump.column - 1), line.length);
    current.dispatch({
      selection: {anchor},
      effects: EditorView.scrollIntoView(anchor, {y: 'center'}),
    });
    current.focus();
  }, [props.jump]);

  return (
    <div
      ref={host}
      className={props.className}
      data-language={props.language}
    />
  );
}
