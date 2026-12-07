/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pine Script v6 editing support: a stream tokenizer that
 * highlights keywords, types, built-in namespaces, functions, variables and
 * constants, `//` comments for comment toggling, block indentation, and
 * completion of the built-in names. The names come from the reference
 * inventory (`pine-builtins.json`, written by `scripts/pine-builtins.mjs`).
 * The Terminal does not run Pine yet; this is editing support only.
 */

import type {
  Completion,
  CompletionContext,
  CompletionResult,
} from '@codemirror/autocomplete';
import {
  LanguageSupport,
  StreamLanguage,
  StringStream,
} from '@codemirror/language';
import builtins from './pine-builtins.json';

/** Built-in names of one kind, for fast lookup. */
const FUNCTIONS = new Set(builtins.functions);
const VARIABLES = new Set(builtins.variables);
const CONSTANTS = new Set(builtins.constants);
const TYPES = new Set([...builtins.types, 'void']);
const KEYWORDS = new Set(builtins.keywords);
const NAMESPACES = new Set(builtins.namespaces);
/** Declaration statements, highlighted as keywords at the start of a script. */
const DECLARATIONS = new Set(['indicator', 'strategy', 'library']);
/** Keywords whose line opens an indented block. */
const BLOCK_KEYWORDS = new Set([
  'if',
  'else',
  'for',
  'while',
  'switch',
  'type',
  'enum',
]);
/** Operators, longest first so `:=` wins over `:`. */
const OPERATORS = /^(?::=|=>|==|!=|>=|<=|\+=|-=|\*=|\/=|%=|[-+*/%<>=?:])/;

/** Tokenizer state carried from line to line. */
export interface PineState {
  /** Indentation column of the last line holding code. */
  previousIndent: number;
  /** Whether the last line holding code opens a block. */
  previousOpens: boolean;
  /** Indentation of the current line, read at its start. */
  lineIndent: number;
  /** First word of the current line's code, or ''. */
  firstWord: string;
  /** Last code token of the current line, or ''. */
  lastToken: string;
}

/**
 * Returns the highlight style of a word or dotted name.
 * @param name The name, such as `ta.sma` or `close`.
 * @param call Whether an opening parenthesis follows it.
 * @return A token style of the stream parser.
 */
export function pineNameStyle(name: string, call: boolean): string {
  if (KEYWORDS.has(name)) return 'keyword';
  if (name === 'true' || name === 'false') return 'bool';
  if (name === 'na') return 'null';
  if (DECLARATIONS.has(name) && call) return 'keyword';
  if (TYPES.has(name) && !call) return 'typeName';
  if (FUNCTIONS.has(name) && (call || !VARIABLES.has(name))) {
    return 'variableName.function.standard';
  }
  if (VARIABLES.has(name)) return 'variableName.standard';
  if (CONSTANTS.has(name)) return 'variableName.constant';
  if (TYPES.has(name)) return 'typeName';
  if (NAMESPACES.has(name)) return 'namespace';
  if (call) return 'variableName.function';
  return 'variableName';
}

/**
 * Notes the end of a line holding code: its indentation and whether it
 * opens a block (an `if`, `for`, `while`, `switch`, `type` or `enum`
 * line, an `else`, or a line ending in `=>` such as a function header).
 * @param stream Stream at the line's end.
 * @param state Tokenizer state.
 */
function endLine(stream: StringStream, state: PineState): void {
  if (!stream.eol() || state.firstWord === '') return;
  state.previousIndent = state.lineIndent;
  state.previousOpens =
    BLOCK_KEYWORDS.has(state.firstWord) || state.lastToken === '=>';
}

/**
 * Reads one token of a Pine line.
 * @param stream Line stream.
 * @param state Tokenizer state.
 * @return The token's style, or null for plain text.
 */
function token(stream: StringStream, state: PineState): string | null {
  if (stream.sol()) {
    state.lineIndent = stream.indentation();
    state.firstWord = '';
    state.lastToken = '';
  }
  if (stream.eatSpace()) {
    endLine(stream, state);
    return null;
  }
  if (stream.match('//')) {
    const annotation = /^\s*@\w+/.test(stream.string.slice(stream.pos));
    stream.skipToEnd();
    endLine(stream, state);
    return annotation ? 'meta' : 'lineComment';
  }
  let style: string | null;
  const quote = stream.peek();
  if (quote === '"' || quote === "'") {
    stream.next();
    let escaped = false;
    for (;;) {
      const next = stream.next();
      if (next === undefined || (next === quote && !escaped)) break;
      escaped = !escaped && next === '\\';
    }
    style = 'string';
  } else if (stream.match(/^#[0-9a-fA-F]{6}(?:[0-9a-fA-F]{2})?\b/)) {
    style = 'color';
  } else if (stream.match(/^(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?/)) {
    style = 'number';
  } else if (stream.match(/^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*/)) {
    const name = stream.current();
    const call = /^\s*(?:<[^>]*>\s*)?\(/.test(stream.string.slice(stream.pos));
    style = pineNameStyle(name, call);
    if (state.firstWord === '') state.firstWord = name;
  } else if (stream.match(OPERATORS)) {
    style = 'operator';
  } else {
    stream.next();
    style = /[()[\]{}]/.test(stream.current()) ? 'bracket' : 'punctuation';
  }
  if (state.firstWord === '') state.firstWord = stream.current();
  state.lastToken = stream.current();
  endLine(stream, state);
  return style;
}

/**
 * Returns the start state of the tokenizer.
 * @return A state before the first line.
 */
function startState(): PineState {
  return {
    previousIndent: 0,
    previousOpens: false,
    lineIndent: 0,
    firstWord: '',
    lastToken: '',
  };
}

/**
 * Tokenizes lines of Pine, for tests and tools.
 * @param lines Source lines.
 * @return Per line, the tokens as `[text, style]`; plain text has style
 *     null.
 */
export function pineTokens(
  lines: readonly string[]
): Array<Array<[string, string | null]>> {
  const state = startState();
  return lines.map(line => {
    const stream = new StringStream(line, 4, 4);
    const out: Array<[string, string | null]> = [];
    while (!stream.eol()) {
      stream.start = stream.pos;
      const style = token(stream, state);
      if (stream.pos === stream.start) stream.next();
      out.push([stream.current(), style]);
    }
    return out;
  });
}

/** The Pine Script stream language. */
export const pineLanguage = StreamLanguage.define<PineState>({
  name: 'pine',
  startState,
  token,
  indent(state, textAfter, context) {
    const base =
      state.previousIndent + (state.previousOpens ? context.unit : 0);
    return /^\s*else\b/.test(textAfter)
      ? Math.max(0, base - context.unit)
      : base;
  },
  languageData: {
    commentTokens: {line: '//'},
    closeBrackets: {brackets: ['(', '[', '{', '"', "'"]},
    indentOnInput: /^\s*else$/,
  },
});

/**
 * Returns whether a position sits in a `//` comment or a string literal of
 * its line.
 * @param before Line text before the position.
 * @param comment Line comment marker, such as `//` or `#`.
 * @return True inside a comment or an open string.
 */
export function inCommentOrString(before: string, comment: string): boolean {
  let quote: string | null = null;
  for (let i = 0; i < before.length; i++) {
    const ch = before[i];
    if (quote !== null) {
      if (ch === '\\') i++;
      else if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (before.startsWith(comment, i)) {
      return true;
    }
  }
  return quote !== null;
}

/** Completion options of every built-in name, built once. */
const BUILTIN_OPTIONS: readonly Completion[] = [
  ...builtins.keywords.map(label => ({label, type: 'keyword'})),
  ...builtins.types.map(label => ({label, type: 'type'})),
  ...builtins.namespaces.map(label => ({label, type: 'namespace'})),
  ...builtins.functions.map(label => ({label, type: 'function'})),
  ...builtins.variables.map(label => ({label, type: 'variable'})),
  ...builtins.constants.map(label => ({label, type: 'constant'})),
];

/**
 * Completes Pine built-in names (dotted names such as `ta.sma` included)
 * and the names the script declares; quiet in comments and strings.
 * @param context Completion request.
 * @return Options from the start of the word, or null.
 */
export function pineCompletions(
  context: CompletionContext
): CompletionResult | null {
  const word = context.matchBefore(/[A-Za-z_][\w.]*/);
  if (!word && !context.explicit) return null;
  const line = context.state.doc.lineAt(context.pos);
  if (inCommentOrString(line.text.slice(0, context.pos - line.from), '//')) {
    return null;
  }
  const local = new Set<string>();
  const declared =
    /^\s*(?:var\s+|varip\s+)?(?:\w+\s+)?([A-Za-z_]\w*)\s*(?:=|\()/;
  for (const text of context.state.doc.iterLines()) {
    const match = declared.exec(text);
    const name = match?.[1];
    if (name && !KEYWORDS.has(name) && !FUNCTIONS.has(name)) local.add(name);
  }
  return {
    from: word ? word.from : context.pos,
    options: [
      ...[...local].map(label => ({label, type: 'variable'})),
      ...BUILTIN_OPTIONS,
    ],
    validFor: /^[\w.]*$/,
  };
}

/**
 * Returns Pine Script language support with its completions.
 * @return The extension.
 */
export function pine(): LanguageSupport {
  return new LanguageSupport(pineLanguage, [
    pineLanguage.data.of({autocomplete: pineCompletions}),
  ]);
}
