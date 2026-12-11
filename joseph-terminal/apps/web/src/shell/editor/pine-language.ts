/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Pine Script v6 language mode of the script editor:
 *
 * - a stream tokenizer that highlights keywords, declaration statements,
 *   types and qualifiers (generic ones too), the script's own types,
 *   annotations, built-in namespaces, functions, variables and constants;
 * - block indentation (`if`, `else`, `for`, `while`, `switch`, `type`,
 *   `enum`, function headers ending in `=>`), `//` comments for comment
 *   toggling and bracket closing;
 * - completion of every built-in (with its signatures), the members of a
 *   namespace after its dot, the script's functions, variables, types,
 *   enum members and type fields, the methods of a value's type, named
 *   arguments inside a call, and annotations after `//@`;
 * - signature help while typing a call's arguments, and hover docs.
 *
 * Built-in data comes from `pine-reference.ts` (the engine's signature
 * table); the script's own names from `pine-symbols.ts`.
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
import {StateField, type EditorState, type Extension} from '@codemirror/state';
import {
  EditorView,
  hoverTooltip,
  showTooltip,
  type Tooltip,
} from '@codemirror/view';
import {
  REFERENCE,
  builtinDoc,
  distinctOverloads,
  methodsOf,
  namespaceMembers,
  overloadsOf,
  paramInfo,
  type NameDoc,
  type ParamInfo,
} from './pine-reference';
import {
  scriptSymbols,
  userSignature,
  type ScriptSymbols,
  type UserFunction,
} from './pine-symbols';

/** Built-in names of one kind, for fast lookup. */
const FUNCTIONS = new Set(Object.keys(REFERENCE.functions));
const VARIABLES = new Set(Object.keys(REFERENCE.variables));
const CONSTANTS = new Set(Object.keys(REFERENCE.constants));
const TYPES = new Set([...REFERENCE.types, 'void']);
const KEYWORDS = new Set(REFERENCE.keywords);
const NAMESPACES = new Set(REFERENCE.namespaces);
/** Declaration statements, highlighted as keywords. */
const DECLARATIONS = new Set(['indicator', 'strategy', 'library', 'study']);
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
  /** Names of the types and enums declared so far. */
  userTypes: string[];
}

/**
 * Returns the highlight style of a word or dotted name.
 * @param name The name, such as `ta.sma` or `close`.
 * @param call Whether an opening parenthesis follows it.
 * @param userTypes Types and enums the script declared.
 * @return A token style of the stream parser.
 */
export function pineNameStyle(
  name: string,
  call: boolean,
  userTypes: readonly string[] = []
): string {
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
  const owner = name.split('.')[0] ?? '';
  if (userTypes.includes(name)) return 'typeName';
  if (userTypes.includes(owner) && name.includes('.')) {
    return call ? 'variableName.function' : 'variableName.constant';
  }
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
    const rest = stream.string.slice(stream.pos);
    const call = /^\s*(?:<[^>]*>\s*)?\(/.test(rest);
    // `array<float>` and `map<string, int>` name types.
    const generic = !call && /^<[\w\s,.<>]*>/.test(rest);
    if (
      (state.firstWord === 'type' || state.firstWord === 'enum') &&
      state.lastToken === state.firstWord &&
      !state.userTypes.includes(name)
    ) {
      state.userTypes = [...state.userTypes, name];
    }
    style = generic ? 'typeName' : pineNameStyle(name, call, state.userTypes);
    if (
      state.firstWord === 'type' &&
      state.lastToken === 'type' &&
      style !== 'keyword'
    ) {
      style = 'typeName';
    }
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
    userTypes: [],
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
  copyState: state => ({...state, userTypes: [...state.userTypes]}),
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

/** The call the cursor is inside, as signature help reads it. */
export interface CallSite {
  /** Called name, such as `ta.sma` or `myFunction`. */
  name: string;
  /** Offset of the opening parenthesis. */
  open: number;
  /** 0-based index of the argument the cursor is in. */
  argument: number;
  /** Name of the current argument when it is named (`title = …`). */
  named: string | null;
  /** Names of the named arguments already given. */
  used: string[];
  /** Whether the current argument is still empty before the cursor. */
  empty: boolean;
}

/** One open bracket while scanning for the call site. */
interface Frame {
  /** The bracket. */
  bracket: string;
  /** Callee for `(`, else ''. */
  name: string;
  /** Offset of the bracket. */
  open: number;
  /** Argument index. */
  argument: number;
  /** Offset where the current argument starts. */
  start: number;
  /** Name of the current argument when named. */
  named: string | null;
  /** Named arguments given. */
  used: string[];
}

/** Characters before the cursor the call scan reads at most. */
const CALL_SCAN_LIMIT = 8000;

/**
 * Finds the call whose argument list holds a position: the innermost open
 * parenthesis before it, outside strings and comments.
 * @param text Document text.
 * @param pos Cursor offset.
 * @return The call site, or null outside any call.
 */
export function callAt(text: string, pos: number): CallSite | null {
  const from = Math.max(0, pos - CALL_SCAN_LIMIT);
  const stack: Frame[] = [];
  let quote: string | null = null;
  for (let i = from; i < pos; i++) {
    const ch = text[i] ?? '';
    if (quote !== null) {
      if (ch === '\\') i++;
      else if (ch === quote || ch === '\n') quote = null;
      continue;
    }
    if (ch === '/' && text[i + 1] === '/') {
      const end = text.indexOf('\n', i);
      if (end < 0 || end >= pos) return null;
      i = end;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '(' || ch === '[' || ch === '{') {
      const before = text.slice(Math.max(from, i - 200), i);
      const callee = /([A-Za-z_][\w.]*)(?:<[^>()]*>)?\s*$/.exec(before);
      stack.push({
        bracket: ch,
        name: ch === '(' ? (callee?.[1] ?? '') : '',
        open: i,
        argument: 0,
        start: i + 1,
        named: null,
        used: [],
      });
    } else if (ch === ')' || ch === ']' || ch === '}') {
      stack.pop();
    } else if (ch === ',') {
      const top = stack.at(-1);
      if (top) {
        top.argument++;
        top.start = i + 1;
        top.named = null;
      }
    } else if (ch === '=') {
      const top = stack.at(-1);
      const prev = text[i - 1] ?? '';
      const next = text[i + 1] ?? '';
      if (
        top?.bracket === '(' &&
        !'=!<>:+-*/%'.includes(prev) &&
        next !== '=' &&
        next !== '>'
      ) {
        const arg = /^\s*([A-Za-z_]\w*)\s*$/.exec(text.slice(top.start, i));
        if (arg?.[1]) {
          top.named = arg[1];
          top.used.push(arg[1]);
        }
      }
    }
  }
  if (quote !== null) return null;
  const top = stack.at(-1);
  if (!top || top.bracket !== '(' || top.name === '') return null;
  return {
    name: top.name,
    open: top.open,
    argument: top.argument,
    named: top.named,
    used: top.used,
    empty: text.slice(top.start, pos).trim() === '',
  };
}

/** One signature signature help can show. */
export interface CallSignature {
  /** Text before the parameter list, such as `ta.sma`. */
  label: string;
  /** Parameters. */
  params: ParamInfo[];
  /** Returned type, or ''. */
  returns: string;
  /** Notes of the parameters, for a script's function. */
  docs: string[];
}

/**
 * Returns the signatures of a called name: a built-in's distinct
 * overloads, a script function's parameters, a type's `new`.
 * @param name Called name.
 * @param symbols The script's names.
 * @return Signatures, or an empty list for unknown names.
 */
export function signaturesOf(
  name: string,
  symbols: ScriptSymbols
): CallSignature[] {
  const own = ownFunction(name, symbols);
  if (own) {
    const params = own.method ? own.params.slice(1) : own.params;
    return [
      {
        label: own.name,
        params: params.map(param => ({
          name: param.name,
          type: param.type,
          optional: param.defaultValue !== null,
        })),
        returns: '',
        docs: params.map(param => param.doc),
      },
    ];
  }
  const dot = name.lastIndexOf('.');
  const owner = dot > 0 ? name.slice(0, dot) : '';
  const udt = symbols.types.get(owner);
  if (udt && name.slice(dot + 1) === 'new') {
    return [
      {
        label: name,
        params: udt.fields.map(field => ({
          name: field.name,
          type: field.type,
          optional: true,
        })),
        returns: udt.name,
        docs: udt.fields.map(field => field.doc),
      },
    ];
  }
  let builtin = name;
  if (overloadsOf(builtin).length === 0 && dot > 0) {
    // A method call on a value: `levels.push(x)` calls `array.push`.
    const method = REFERENCE.methods[name.slice(dot + 1)];
    const receiver = symbols.variables.get(owner)?.type ?? '';
    const pair = method?.find(item =>
      (item[1] ?? '').split('/').includes(receiver)
    );
    if (pair?.[0]) {
      return distinctOverloads(overloadsOf(pair[0])).map(overload => ({
        label: name,
        params: overload.params.slice(1).map(paramInfo),
        returns: overload.returns,
        docs: [],
      }));
    }
    builtin = '';
  }
  return distinctOverloads(overloadsOf(builtin)).map(overload => ({
    label: `${name}${overload.generic ?? ''}`,
    params: overload.params.map(paramInfo),
    returns: overload.returns,
    docs: [],
  }));
}

/**
 * Finds a script function by a called name (`f` or, for methods,
 * `value.f`).
 * @param name Called name.
 * @param symbols The script's names.
 * @return The function, or undefined.
 */
function ownFunction(
  name: string,
  symbols: ScriptSymbols
): UserFunction | undefined {
  const direct = symbols.functions.get(name);
  if (direct) return direct;
  const dot = name.lastIndexOf('.');
  if (dot < 0) return undefined;
  const method = symbols.functions.get(name.slice(dot + 1));
  return method?.method ? method : undefined;
}

/**
 * Picks the signature and parameter a call site points at.
 * @param signatures Signatures of the callee.
 * @param site Call site.
 * @return Index of the signature and of the active parameter (-1 when the
 *     argument matches none).
 */
export function activeParameter(
  signatures: readonly CallSignature[],
  site: Pick<CallSite, 'argument' | 'named' | 'used'>
): {signature: number; param: number} {
  for (let index = 0; index < signatures.length; index++) {
    const params = signatures[index]?.params ?? [];
    if (site.named !== null) {
      const param = params.findIndex(item => item.name === site.named);
      if (param >= 0) return {signature: index, param};
      continue;
    }
    const variadic = params.at(-1)?.name.endsWith('...') === true;
    if (site.argument < params.length || variadic) {
      return {
        signature: index,
        param: Math.min(site.argument, params.length - 1),
      };
    }
  }
  return {signature: 0, param: -1};
}

/** Script names of a document, kept until the document changes. */
const symbolsField = StateField.define<ScriptSymbols>({
  create: state => scriptSymbols(state.doc.toString()),
  update: (value, transaction) =>
    transaction.docChanged
      ? scriptSymbols(transaction.state.doc.toString())
      : value,
});

/**
 * Returns the script names of an editor state.
 * @param state Editor state with the Pine extension.
 * @return Its names, read now when the field is absent.
 */
function symbolsOf(state: EditorState): ScriptSymbols {
  return (
    state.field(symbolsField, false) ?? scriptSymbols(state.doc.toString())
  );
}

/**
 * Creates an element with text.
 * @param tag Tag name.
 * @param className Class name.
 * @param text Text content.
 * @return The element.
 */
function element(tag: string, className: string, text = ''): HTMLElement {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
}

/**
 * Renders the documentation of a name.
 * @param doc Built-in or script documentation.
 * @return Tooltip content.
 */
export function renderDoc(doc: NameDoc & {notes?: string[]}): HTMLElement {
  const box = element('div', 'cm-pine-doc');
  box.dataset.testid = 'pine-doc';
  box.append(element('div', 'cm-pine-doc__kind', doc.kind));
  for (const line of doc.lines.slice(0, 8)) {
    box.append(element('code', 'cm-pine-doc__signature', line));
  }
  if (doc.lines.length > 8) {
    box.append(
      element('div', 'cm-pine-doc__note', `+${doc.lines.length - 8} overloads`)
    );
  }
  for (const note of doc.notes ?? []) {
    if (note) box.append(element('div', 'cm-pine-doc__note', note));
  }
  if (doc.link) {
    const link = document.createElement('a');
    link.className = 'cm-pine-doc__link';
    link.href = doc.link;
    link.target = '_blank';
    link.rel = 'noreferrer';
    link.textContent = 'Reference manual';
    box.append(link);
  }
  return box;
}

/**
 * Documents a name from the script or the reference.
 * @param name Name, dotted or not.
 * @param symbols The script's names.
 * @return Documentation, or null when the name is unknown.
 */
export function describeName(
  name: string,
  symbols: ScriptSymbols
): (NameDoc & {notes: string[]}) | null {
  const fn = ownFunction(name, symbols);
  if (fn) {
    return {
      name,
      kind: 'function',
      lines: [userSignature(fn)],
      link: null,
      notes: [
        fn.doc,
        ...fn.params.map(param =>
          param.doc ? `${param.name}: ${param.doc}` : ''
        ),
        fn.returns ? `Returns ${fn.returns}` : '',
      ],
    };
  }
  const type = symbols.types.get(name);
  if (type) {
    return {
      name,
      kind: 'type',
      lines: [
        `type ${type.name}`,
        ...type.fields.map(field => `    ${field.type} ${field.name}`),
      ],
      link: null,
      notes: [type.doc],
    };
  }
  const enumeration = symbols.enums.get(name);
  if (enumeration) {
    return {
      name,
      kind: 'type',
      lines: [
        `enum ${enumeration.name}`,
        ...enumeration.members.map(member => `    ${member.name}`),
      ],
      link: null,
      notes: [enumeration.doc],
    };
  }
  const dot = name.lastIndexOf('.');
  if (dot > 0) {
    const owner = name.slice(0, dot);
    const member = name.slice(dot + 1);
    const ownerEnum = symbols.enums.get(owner);
    const item = ownerEnum?.members.find(entry => entry.name === member);
    if (item) {
      return {
        name,
        kind: 'constant',
        lines: [`${owner}.${item.name}${item.title ? ` "${item.title}"` : ''}`],
        link: null,
        notes: [],
      };
    }
    const ownerType = symbols.variables.get(owner)?.type ?? '';
    const field = symbols.types
      .get(ownerType)
      ?.fields.find(entry => entry.name === member);
    if (field) {
      return {
        name,
        kind: 'variable',
        lines: [`${ownerType}.${field.name}: ${field.type}`],
        link: null,
        notes: [field.doc],
      };
    }
  }
  const variable = symbols.variables.get(name);
  if (variable && !VARIABLES.has(name)) {
    return {
      name,
      kind: 'variable',
      lines: [`${name}${variable.type ? `: ${variable.type}` : ''}`],
      link: null,
      notes: [variable.doc, `Declared on line ${variable.line}`],
    };
  }
  const path = symbols.imports.get(name);
  if (path) {
    return {
      name,
      kind: 'namespace',
      lines: [`import ${path} as ${name}`],
      link: null,
      notes: [],
    };
  }
  const builtin = builtinDoc(name);
  return builtin ? {...builtin, notes: []} : null;
}

/**
 * Returns a completion option of a built-in name.
 * @param name Full name.
 * @param kind Its kind.
 * @param label Text shown and inserted (a member's name after its dot).
 * @return The option, with its signatures or type as detail and info.
 */
function builtinOption(name: string, kind: string, label: string): Completion {
  const overloads = kind === 'function' ? overloadsOf(name) : [];
  const first = overloads[0];
  const detail = first
    ? `(${first.params.map(param => paramInfo(param).name).join(', ')})`
    : (REFERENCE.variables[name] ?? REFERENCE.constants[name] ?? '');
  return {
    label,
    type: kind,
    detail,
    info: () => {
      const doc = builtinDoc(name);
      return doc ? renderDoc(doc) : null;
    },
  };
}

/** Completion options of the top-level built-in names, built once. */
let topLevel: Completion[] | null = null;

/**
 * Returns the built-in names a script may type without a dot: keywords,
 * types, namespaces and undotted functions, variables and constants.
 * @return Options.
 */
function topLevelOptions(): Completion[] {
  if (topLevel) return topLevel;
  const options: Completion[] = [
    ...REFERENCE.keywords.map(label => ({label, type: 'keyword'})),
    ...['true', 'false', 'na'].map(label => ({label, type: 'constant'})),
    ...[...TYPES]
      .filter(name => !name.includes('.'))
      .map(label => ({label, type: 'type'})),
    ...REFERENCE.namespaces
      .filter(name => !TYPES.has(name))
      .map(label => ({label, type: 'namespace', detail: 'namespace'})),
  ];
  for (const name of Object.keys(REFERENCE.functions)) {
    if (!name.includes('.')) {
      options.push(builtinOption(name, 'function', name));
    }
  }
  for (const name of Object.keys(REFERENCE.variables)) {
    if (!name.includes('.')) {
      options.push(builtinOption(name, 'variable', name));
    }
  }
  for (const name of Object.keys(REFERENCE.constants)) {
    if (!name.includes('.')) {
      options.push(builtinOption(name, 'constant', name));
    }
  }
  topLevel = options;
  return options;
}

/**
 * Returns the options after a dot: a namespace's members, a type's `new`
 * and `copy`, an enum's members, a value's fields and methods.
 * @param prefix Text before the last dot, such as `ta` or `myPoint`.
 * @param symbols The script's names.
 * @return Options labelled with the part after the dot, or null when the
 *     prefix is unknown.
 */
function memberOptions(
  prefix: string,
  symbols: ScriptSymbols
): Completion[] | null {
  const ownType = symbols.types.get(prefix);
  if (ownType) {
    return [
      {
        label: 'new',
        type: 'function',
        detail: `(${ownType.fields.map(field => field.name).join(', ')})`,
      },
      {label: 'copy', type: 'function', detail: '(object)'},
    ];
  }
  const ownEnum = symbols.enums.get(prefix);
  if (ownEnum) {
    return ownEnum.members.map(member => ({
      label: member.name,
      type: 'enum',
      detail: member.title ?? '',
    }));
  }
  const variable = symbols.variables.get(prefix);
  if (variable && !NAMESPACES.has(prefix)) {
    const options: Completion[] = [];
    const udt = symbols.types.get(variable.type);
    for (const field of udt?.fields ?? []) {
      options.push({
        label: field.name,
        type: 'property',
        detail: field.type,
        info: field.doc || undefined,
      });
    }
    for (const method of methodsOf(variable.type)) {
      options.push(builtinOption(method.fn, 'method', method.name));
    }
    for (const fn of symbols.functions.values()) {
      if (
        fn.method &&
        fn.params[0]?.type.replace(/<.*$/, '') === variable.type
      ) {
        options.push({
          label: fn.name,
          type: 'method',
          detail: userSignature(fn),
        });
      }
    }
    return options;
  }
  const members = namespaceMembers(prefix);
  if (members.length === 0) return null;
  const depth = prefix.length + 1;
  const seen = new Set<string>();
  const options: Completion[] = [];
  for (const member of members) {
    const rest = member.name.slice(depth);
    const next = rest.split('.')[0] ?? '';
    if (rest.includes('.')) {
      // A nested namespace such as `chart.point` under `chart`.
      if (!seen.has(next)) {
        seen.add(next);
        options.push({label: next, type: 'namespace', detail: 'namespace'});
      }
      continue;
    }
    options.push(builtinOption(member.name, member.kind, rest));
  }
  return options;
}

/**
 * Completes Pine: built-ins and the script's own names, namespace members
 * after a dot, named arguments inside calls and annotations after `//@`;
 * quiet in other comments and in strings.
 * @param context Completion request.
 * @return Options from the start of the word, or null.
 */
export function pineCompletions(
  context: CompletionContext
): CompletionResult | null {
  const line = context.state.doc.lineAt(context.pos);
  const before = line.text.slice(0, context.pos - line.from);
  const annotation = /\/\/\s*@[\w=]*$/.exec(before);
  if (annotation) {
    const at = before.lastIndexOf('@');
    return {
      from: line.from + at,
      options: REFERENCE.annotations.map(label => ({
        label,
        type: 'keyword',
        apply: label === '@version=' ? '@version=6' : `${label} `,
      })),
    };
  }
  if (inCommentOrString(before, '//')) return null;
  const word = context.matchBefore(/[A-Za-z_][\w.]*/);
  if (!word && !context.explicit) return null;
  const symbols = symbolsOf(context.state);
  const text = word?.text ?? '';
  const dot = text.lastIndexOf('.');
  if (dot >= 0) {
    const options = memberOptions(text.slice(0, dot), symbols);
    if (!options) return null;
    return {
      from: (word?.from ?? context.pos) + dot + 1,
      options,
      validFor: /^\w*$/,
    };
  }
  const options: Completion[] = [];
  const site = callAt(context.state.doc.toString(), context.pos);
  if (site && site.named === null) {
    const signatures = signaturesOf(site.name, symbols);
    const seen = new Set<string>(site.used);
    for (const signature of signatures) {
      for (const param of signature.params) {
        if (seen.has(param.name) || param.name.includes('...')) continue;
        seen.add(param.name);
        options.push({
          label: `${param.name} = `,
          type: 'property',
          detail: param.type,
          boost: 2,
        });
      }
    }
  }
  for (const fn of symbols.functions.values()) {
    if (!fn.method) {
      options.push({
        label: fn.name,
        type: 'function',
        detail: userSignature(fn).slice(fn.name.length),
        info: fn.doc || undefined,
        boost: 1,
      });
    }
  }
  for (const variable of symbols.variables.values()) {
    if (!FUNCTIONS.has(variable.name) && !VARIABLES.has(variable.name)) {
      options.push({
        label: variable.name,
        type: 'variable',
        detail: variable.type,
        boost: 1,
      });
    }
  }
  for (const name of [...symbols.types.keys(), ...symbols.enums.keys()]) {
    options.push({label: name, type: 'class', boost: 1});
  }
  for (const alias of symbols.imports.keys()) {
    options.push({label: alias, type: 'namespace', detail: 'library'});
  }
  options.push(...topLevelOptions());
  return {
    from: word ? word.from : context.pos,
    options,
    validFor: /^\w*$/,
  };
}

/**
 * Returns the dotted name under a position: the chain up to and including
 * the segment the position is in (`ta` over `ta`, `ta.sma` over `sma`).
 * @param text Line text.
 * @param offset Position within the line.
 * @return The name and its start and end within the line, or null.
 */
export function nameAt(
  text: string,
  offset: number
): {name: string; from: number; to: number} | null {
  let start = offset;
  while (start > 0 && /[\w.]/.test(text[start - 1] ?? '')) {
    start--;
  }
  let end = offset;
  while (end < text.length && /\w/.test(text[end] ?? '')) {
    end++;
  }
  const name = text.slice(start, end).replace(/^\.+/, '');
  if (!/^[A-Za-z_][\w.]*$/.test(name) || name.endsWith('.')) return null;
  return {name, from: end - name.length, to: end};
}

/** Hover docs of built-ins and the script's names. */
const pineHover = hoverTooltip((view, pos) => {
  const line = view.state.doc.lineAt(pos);
  const before = line.text.slice(0, pos - line.from);
  if (inCommentOrString(before, '//')) return null;
  const found = nameAt(line.text, pos - line.from);
  if (!found) return null;
  const doc = describeName(found.name, symbolsOf(view.state));
  if (!doc) return null;
  return {
    pos: line.from + found.from,
    end: line.from + found.to,
    above: true,
    create: () => ({dom: renderDoc(doc)}),
  };
});

/**
 * Renders signature help for a call site.
 * @param signatures Signatures of the callee.
 * @param site Call site.
 * @return Tooltip content.
 */
export function renderSignatureHelp(
  signatures: readonly CallSignature[],
  site: CallSite
): HTMLElement {
  const {signature: chosen, param: active} = activeParameter(signatures, site);
  const signature = signatures[chosen] ?? signatures[0];
  const box = element('div', 'cm-pine-signature');
  box.dataset.testid = 'pine-signature';
  if (!signature) return box;
  const code = element(
    'code',
    'cm-pine-signature__code',
    `${signature.label}(`
  );
  signature.params.forEach((param, index) => {
    if (index > 0) code.append(', ');
    const part = element(
      'span',
      index === active ? 'cm-pine-signature__active' : '',
      `${param.name}${param.optional ? '?' : ''}${param.type ? `: ${param.type}` : ''}`
    );
    code.append(part);
  });
  code.append(`)${signature.returns ? ` → ${signature.returns}` : ''}`);
  box.append(code);
  if (signatures.length > 1) {
    box.append(
      element(
        'div',
        'cm-pine-doc__note',
        `Overload ${chosen + 1} of ${signatures.length}`
      )
    );
  }
  const note = signature.docs[active];
  if (note) box.append(element('div', 'cm-pine-doc__note', note));
  return box;
}

/**
 * Returns the signature help tooltip of an editor state.
 * @param state Editor state.
 * @return Tooltip at the call's parenthesis, or null outside known calls.
 */
function signatureTooltip(state: EditorState): Tooltip | null {
  const selection = state.selection.main;
  if (!selection.empty) return null;
  const site = callAt(state.doc.toString(), selection.head);
  if (!site) return null;
  const signatures = signaturesOf(site.name, symbolsOf(state));
  if (signatures.length === 0) return null;
  return {
    pos: selection.head,
    above: true,
    strictSide: true,
    arrow: false,
    create: () => ({dom: renderSignatureHelp(signatures, site)}),
  };
}

/** Signature help while the cursor is in a call's arguments. */
const signatureField = StateField.define<Tooltip | null>({
  create: signatureTooltip,
  update(value, transaction) {
    if (!transaction.docChanged && !transaction.selection) return value;
    return signatureTooltip(transaction.state);
  },
  provide: field => showTooltip.from(field),
});

/** Looks of the hover and signature tooltips. */
const tooltipTheme = EditorView.baseTheme({
  '.cm-pine-doc, .cm-pine-signature': {
    display: 'flex',
    flexDirection: 'column',
    gap: '2px',
    maxWidth: '640px',
    padding: '4px 8px',
  },
  '.cm-pine-doc__kind': {fontSize: '0.85em', opacity: '0.7'},
  '.cm-pine-doc__signature, .cm-pine-signature__code': {
    whiteSpace: 'pre-wrap',
  },
  '.cm-pine-doc__note': {fontSize: '0.9em', opacity: '0.85'},
  '.cm-pine-signature__active': {
    fontWeight: '700',
    textDecoration: 'underline',
  },
});

/**
 * Returns Pine Script language support: highlighting, indentation,
 * completion, signature help and hover docs.
 * @return The extension.
 */
export function pine(): LanguageSupport {
  const support: Extension[] = [
    pineLanguage.data.of({autocomplete: pineCompletions}),
    symbolsField,
    signatureField,
    pineHover,
    tooltipTheme,
  ];
  return new LanguageSupport(pineLanguage, support);
}
