/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure helpers of the script editor that need no editor
 * view: where a `ScriptDiagnostic` lands in a document, the outline of a
 * Python, Pine or Rust source, the line and column of an offset, and the
 * editor keys built from the keymap contract's `editor` and `editorText`
 * focus contexts.
 */

import type {ScriptDiagnostic} from '@joseph/contracts';
import type {KeymapContextBinding} from '@joseph/terminal-shell';

/** The parts of a document the range mapping reads (CodeMirror `Text`). */
export interface LineSource {
  /** Number of lines, at least one. */
  readonly lines: number;
  /**
   * Returns a 1-based line.
   * @param n Line number from 1 through `lines`.
   */
  line(n: number): {
    readonly from: number;
    readonly to: number;
    readonly text: string;
  };
}

/** A document that finds the line of an offset (CodeMirror `Text`). */
export interface LineLookup {
  /**
   * Returns the line holding an offset.
   * @param offset Document offset.
   */
  lineAt(offset: number): {readonly number: number; readonly from: number};
}

/** A 1-based line and column. */
export interface LineColumn {
  /** 1-based line. */
  line: number;
  /** 1-based column. */
  column: number;
}

/** A document range in offsets, `from` <= `to`. */
export interface OffsetRange {
  /** Start offset. */
  from: number;
  /** End offset. */
  to: number;
}

/**
 * Clamps a 1-based line and column to an offset of the document.
 * @param doc Document.
 * @param line 1-based line; out-of-range values clamp to the first or last.
 * @param column 1-based column in characters; clamps to the line.
 * @return The offset.
 */
function offsetOf(doc: LineSource, line: number, column: number): number {
  const target = doc.line(Math.min(Math.max(1, Math.trunc(line)), doc.lines));
  const length = target.to - target.from;
  return target.from + Math.min(Math.max(0, Math.trunc(column) - 1), length);
}

/**
 * Returns the range a diagnostic marks. A diagnostic with an end marks up
 * to it; one without marks the word (or dotted name) at its position, or
 * its whole line
 * when no word starts there. Positions past the document clamp to it, and
 * an empty range on a non-empty line widens to one character.
 * @param doc Document.
 * @param diagnostic Server diagnostic with 1-based line and column.
 * @return Offsets to underline.
 */
export function diagnosticRange(
  doc: LineSource,
  diagnostic: ScriptDiagnostic
): OffsetRange {
  const from = offsetOf(doc, diagnostic.line, diagnostic.column);
  const line = doc.line(Math.min(Math.max(1, diagnostic.line), doc.lines));
  let to: number;
  if (diagnostic.end_line != null && diagnostic.end_column != null) {
    to = offsetOf(doc, diagnostic.end_line, diagnostic.end_column);
  } else {
    const rest = line.text.slice(from - line.from);
    // A dotted name (`ta.sma`, `np.mean`) is marked whole.
    const word = /^\w+(?:\.\w+)*/.exec(rest);
    to = word ? from + word[0].length : from;
    if (to === from) return {from: line.from, to: line.to};
  }
  if (to < from) to = from;
  if (to === from) {
    if (from < line.to) return {from, to: from + 1};
    if (from > line.from) return {from: from - 1, to: from};
  }
  return {from, to};
}

/** One entry of the outline. */
export interface OutlineEntry {
  /** Name shown in the outline. */
  name: string;
  /** What it is. */
  kind: 'class' | 'function' | 'declaration' | 'type' | 'variable';
  /** 1-based line of the definition. */
  line: number;
  /** Nesting depth: 0 at the top level, 1 inside a class. */
  depth: number;
}

/**
 * Lists the classes and functions of a Python source, with methods nested
 * one level under their class.
 * @param source Python source.
 * @return Entries in source order.
 */
export function pythonOutline(source: string): OutlineEntry[] {
  const out: OutlineEntry[] = [];
  const definition = /^(\s*)(?:async\s+)?(class|def)\s+([A-Za-z_]\w*)/;
  source.split(/\r\n|\r|\n/).forEach((text, index) => {
    const match = definition.exec(text);
    if (!match) return;
    const [, indent = '', keyword, name = ''] = match;
    out.push({
      name,
      kind: keyword === 'class' ? 'class' : 'function',
      line: index + 1,
      depth: indent.length > 0 ? 1 : 0,
    });
  });
  return out;
}

/**
 * Lists the declaration (`indicator`, `strategy` or `library` with its
 * title), user types and enums, functions and top-level variables of a
 * Pine source.
 * @param source Pine source.
 * @return Entries in source order.
 */
export function pineOutline(source: string): OutlineEntry[] {
  const out: OutlineEntry[] = [];
  const declaration =
    /^(indicator|strategy|library)\s*\(\s*(?:title\s*=\s*)?(["'])(.*?)\2/;
  const type = /^(?:export\s+)?(type|enum)\s+([A-Za-z_]\w*)/;
  const fn = /^(?:export\s+)?(?:method\s+)?([A-Za-z_]\w*)\s*\([^)]*\)\s*=>/;
  const variable =
    /^(?:var\s+|varip\s+)?(?:(?:const\s+|simple\s+|series\s+)?[A-Za-z_][\w.]*(?:<[^>]*>)?\s+)?([A-Za-z_]\w*)\s*=(?!=)/;
  source.split(/\r\n|\r|\n/).forEach((text, index) => {
    const line = index + 1;
    let match = declaration.exec(text);
    if (match) {
      out.push({
        name: `${match[1]}: ${match[3]}`,
        kind: 'declaration',
        line,
        depth: 0,
      });
      return;
    }
    match = type.exec(text);
    if (match) {
      out.push({name: match[2] ?? '', kind: 'type', line, depth: 0});
      return;
    }
    match = fn.exec(text);
    if (match) {
      out.push({name: match[1] ?? '', kind: 'function', line, depth: 0});
      return;
    }
    match = variable.exec(text);
    if (match && !/^(if|for|while|switch|else|import)\b/.test(text)) {
      out.push({name: match[1] ?? '', kind: 'variable', line, depth: 0});
    }
  });
  return out;
}

/**
 * Lists the structs, enums, traits, impls, functions and top-level
 * constants of a Rust source; a method of an `impl` nests one level under
 * it by its indentation.
 * @param source Rust source.
 * @return Entries in source order.
 */
export function rustOutline(source: string): OutlineEntry[] {
  const out: OutlineEntry[] = [];
  // Optional visibility and safety modifiers, then the item keyword and
  // its name; `const fn` consumes `const` as a modifier, a plain `const`
  // item backtracks into the keyword.
  const item =
    /^(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|unsafe|default|const|extern\s+"[^"]*")\s+)*(struct|enum|trait|fn|const|static)\s+(?:<[^>]*>\s+)?(?:mut\s+)?([A-Za-z_]\w*)/;
  // An `impl` header: its target type, the `for` side skipped.
  const impl =
    /^impl(?:<[^>]*>)?\s+(?:[A-Za-z_][\w.]*\s+for\s+)?([A-Za-z_][\w.]*)/;
  source.split(/\r\n|\r|\n/).forEach((text, index) => {
    const indent = text.match(/^\s*/)?.[0].length ?? 0;
    const line = text.trimStart();
    const block = impl.exec(line);
    if (block && line.endsWith('{')) {
      out.push({
        name: `impl ${block[1] ?? ''}`,
        kind: 'declaration',
        line: index + 1,
        depth: 0,
      });
      return;
    }
    const match = item.exec(line);
    if (!match) return;
    const [, keyword, name = ''] = match;
    if (keyword === 'fn') {
      out.push({
        name,
        kind: 'function',
        line: index + 1,
        depth: indent > 0 ? 1 : 0,
      });
      return;
    }
    if (keyword === 'const' || keyword === 'static') {
      out.push({name, kind: 'variable', line: index + 1, depth: 0});
      return;
    }
    out.push({
      name,
      kind: keyword === 'struct' ? 'class' : 'type',
      line: index + 1,
      depth: 0,
    });
  });
  return out;
}

/**
 * Returns the 1-based line and column of an offset.
 * @param doc Document.
 * @param offset Offset in the document.
 * @return Line and column.
 */
export function lineColumn(doc: LineLookup, offset: number): LineColumn {
  const line = doc.lineAt(offset);
  return {line: line.number, column: offset - line.from + 1};
}

/** Editor commands the keymap contract names. */
export type EditorCommand =
  | 'editor.run'
  | 'editor.save'
  | 'editor.tab.close'
  | 'editor.sidebar.toggle'
  | 'editor.indent'
  | 'editor.outdent'
  | 'editor.newline'
  | 'editor.comment.toggle';

/** Commands the editor implements. */
const EDITOR_COMMANDS: ReadonlySet<string> = new Set<EditorCommand>([
  'editor.run',
  'editor.save',
  'editor.tab.close',
  'editor.sidebar.toggle',
  'editor.indent',
  'editor.outdent',
  'editor.newline',
  'editor.comment.toggle',
]);

/** CodeMirror names of combo keys that differ from a capitalized name. */
const KEY_NAMES: Readonly<Record<string, string>> = {
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  pageup: 'PageUp',
  pagedown: 'PageDown',
  space: 'Space',
  plus: '+',
};

/**
 * Returns a word with its first letter in upper case.
 * @param word Lower-case word, such as `shift`.
 * @return The word capitalized, such as `Shift`.
 */
function capitalize(word: string): string {
  return word.charAt(0).toUpperCase() + word.slice(1);
}

/**
 * Converts a normalized combo (`shift+alt+mod+key`) to CodeMirror's key
 * spelling (`Shift-Alt-Mod-key`).
 * @param combo Normalized combo, such as `mod+enter` or `mod+/`.
 * @return CodeMirror key, such as `Mod-Enter` or `Mod-/`.
 */
export function comboToCodeMirrorKey(combo: string): string {
  const parts = combo.split('+');
  // A trailing empty part means the key itself is `+` (`mod++`).
  const key = combo.endsWith('++') ? '+' : (parts.pop() ?? '');
  const modifiers = parts
    .filter(part => part !== '')
    .map(part => (part === 'mod' ? 'Mod' : capitalize(part)));
  const name = KEY_NAMES[key] ?? (key.length > 1 ? capitalize(key) : key);
  return [...modifiers, name].join('-');
}

/** One editor key: CodeMirror key and the command it runs. */
export interface EditorKey {
  /** CodeMirror key spelling. */
  key: string;
  /** Editor command. */
  command: EditorCommand;
}

/**
 * Builds the editor's keys from the contract bindings in effect in the
 * editor text (`contextBindings(contract, 'editorText')`): exact chords of
 * the editor commands, the innermost binding of a key first.
 * @param bindings Context bindings, innermost first.
 * @return Keys in priority order, one per chord.
 */
export function editorKeys(
  bindings: readonly KeymapContextBinding[]
): EditorKey[] {
  const out: EditorKey[] = [];
  const seen = new Set<string>();
  for (const binding of bindings) {
    if (
      binding.pattern !== 'exact' ||
      binding.combo === null ||
      binding.command === null ||
      !EDITOR_COMMANDS.has(binding.command) ||
      seen.has(binding.combo)
    ) {
      continue;
    }
    seen.add(binding.combo);
    out.push({
      key: comboToCodeMirrorKey(binding.combo),
      // Checked against EDITOR_COMMANDS above.
      command: binding.command as EditorCommand,
    });
  }
  return out;
}
