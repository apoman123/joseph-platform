/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO stand-in for the Market service's Pine compile
 * step. DEMO mode has no Market service, so the DEMO script store checks a
 * Pine script with what the editor knows: the engine's signature table and
 * the script's text. It reports a missing declaration, a declaration that
 * does not fit the script's role, calls of names that are neither built-in
 * nor the script's own, and named arguments a built-in does not take, with
 * the compiler's wording; and it reads the declaration and every `input*`
 * call into the `PineDeclaration` and `InputSpec` contracts the way the
 * engine does (ids are slugged titles, kept unique). It is DEMO data
 * generation, not a compiler: type and qualifier errors, runtime errors and
 * everything else need the Market service, which is the authority.
 */

import type {
  InputSpec,
  JsonValue,
  PineDeclaration,
  ScriptDiagnostic,
} from '@joseph/contracts';
import {REFERENCE, overloadsOf, paramInfo} from './pine-reference';
import {scriptSymbols, splitTopLevel, type ScriptSymbols} from './pine-symbols';

/** One call found in a script. */
export interface FoundCall {
  /** Called name, without a generic placeholder. */
  name: string;
  /** Argument texts, trimmed. */
  args: string[];
  /** 1-based line of the name. */
  line: number;
  /** 1-based column of the name. */
  column: number;
}

/**
 * Finds every call in a script, outside comments and strings.
 * @param source Pine source.
 * @return Calls in source order, with their argument texts.
 */
export function findCalls(source: string): FoundCall[] {
  const calls: FoundCall[] = [];
  const open: Array<{name: string; start: number; at: number}> = [];
  let quote: string | null = null;
  for (let i = 0; i < source.length; i++) {
    const ch = source[i] ?? '';
    if (quote !== null) {
      if (ch === '\\') i++;
      else if (ch === quote || ch === '\n') quote = null;
      continue;
    }
    if (ch === '/' && source[i + 1] === '/') {
      const end = source.indexOf('\n', i);
      i = end < 0 ? source.length : end;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '(') {
      const before = source.slice(Math.max(0, i - 200), i);
      const callee = /([A-Za-z_][\w.]*)(<[^<>()]*>)?\s*$/.exec(before);
      const name = callee?.[1] ?? '';
      const at = i - (callee?.[0].length ?? 0);
      open.push({name, start: i + 1, at});
    } else if (ch === ')') {
      const call = open.pop();
      if (call && call.name !== '') {
        const prefix = source.slice(0, call.at);
        const line = prefix.split('\n').length;
        const column = call.at - prefix.lastIndexOf('\n');
        calls.push({
          name: call.name,
          args: splitTopLevel(source.slice(call.start, i)),
          line,
          column,
        });
      }
    }
  }
  return calls.sort((a, b) => a.line - b.line || a.column - b.column);
}

/** Pine's colour constants, as the engine defines them (`0xRRGGBB`). */
const COLORS: Readonly<Record<string, string>> = {
  aqua: '00BCD4',
  black: '363A45',
  blue: '2196F3',
  fuchsia: 'E040FB',
  gray: '787B86',
  green: '4CAF50',
  lime: '00E676',
  maroon: '880E4F',
  navy: '311B92',
  olive: '808000',
  orange: 'FF9800',
  purple: '9C27B0',
  red: 'FF5252',
  silver: 'B2B5BE',
  teal: '00897B',
  white: 'FFFFFF',
  yellow: 'FFEB3B',
};

/** The bar sources of `input.source`, in the engine's menu order. */
export const SOURCES = [
  'open',
  'high',
  'low',
  'close',
  'hl2',
  'hlc3',
  'ohlc4',
  'hlcc4',
] as const;

/**
 * Reads a constant argument.
 * @param text Argument text.
 * @return Its JSON value: numbers, strings, booleans, colours as
 *     `#RRGGBBAA`, arrays of those; undefined for anything else.
 */
export function literal(text: string): JsonValue | undefined {
  const value = text.trim();
  if (/^-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/.test(value)) {
    return Number(value);
  }
  if (value === 'true' || value === 'false') return value === 'true';
  const quoted = /^(["'])(.*)\1$/s.exec(value);
  if (quoted) {
    return (quoted[2] ?? '').replace(/\\(.)/g, (_, ch: string) =>
      ch === 'n' ? '\n' : ch === 't' ? '\t' : ch
    );
  }
  const hex = /^#([0-9a-fA-F]{6})([0-9a-fA-F]{2})?$/.exec(value);
  if (hex) return `#${hex[1] ?? ''}${hex[2] ?? 'FF'}`.toUpperCase();
  const named = /^color\.(\w+)$/.exec(value);
  if (named && COLORS[named[1] ?? '']) return `#${COLORS[named[1] ?? '']}FF`;
  const list = /^\[(.*)\]$/s.exec(value);
  if (list) {
    const items = splitTopLevel(list[1] ?? '').map(literal);
    return items.every(item => item !== undefined) ? items : undefined;
  }
  return undefined;
}

/**
 * Matches a call's arguments to the parameters of a built-in overload.
 * @param name Built-in name.
 * @param args Argument texts.
 * @return Argument text by parameter name, or null when no overload
 *     takes the arguments' names and count.
 */
export function bindArguments(
  name: string,
  args: readonly string[]
): Map<string, string> | null {
  for (const overload of overloadsOf(name)) {
    const params = overload.params.map(paramInfo);
    const bound = new Map<string, string>();
    let position = 0;
    let fits = true;
    for (const arg of args) {
      if (arg === '') continue;
      const named = /^([A-Za-z_]\w*)\s*=(?!=)\s*(.*)$/s.exec(arg);
      if (named) {
        if (!params.some(param => param.name === named[1])) {
          fits = false;
          break;
        }
        bound.set(named[1] ?? '', named[2] ?? '');
        continue;
      }
      const param = params[position];
      if (!param) {
        // A variadic parameter takes the rest (`math.max(a, b, c)`).
        if (params.at(-1)?.name.endsWith('...')) continue;
        fits = false;
        break;
      }
      bound.set(param.name, arg);
      position++;
    }
    // `input.int(1, "x", [1, 2])` takes the overload with `options`.
    const options = bound.get('minval');
    if (fits && options !== undefined && /^\[/.test(options.trim())) continue;
    if (fits) return bound;
  }
  return null;
}

/** Joseph roles each declaration statement serves. */
const ROLES: Readonly<Record<string, readonly string[]>> = {
  indicator: ['indicator', 'filter', 'alert'],
  strategy: ['strategy', 'alert'],
  library: ['library'],
};

/** What the DEMO check reads from a script. */
export interface PineCheck {
  /** Errors; the script is invalid when there is one. */
  errors: ScriptDiagnostic[];
  /** The declaration, when the script has one. */
  declaration: PineDeclaration | null;
  /** Typed inputs by id, in declaration order. */
  inputs: Record<string, InputSpec>;
}

/**
 * Returns an input id from a title, as the engine slugs it: lower-case
 * letters and digits joined by `_`, `input` when nothing is left.
 * @param title Input title.
 * @return The id.
 */
export function inputId(title: string): string {
  let id = '';
  for (const ch of title) {
    if (/[\p{L}\p{N}]/u.test(ch)) id += ch.toLowerCase();
    else if (id !== '' && !id.endsWith('_')) id += '_';
  }
  id = id.replace(/_+$/, '');
  return id === '' ? 'input' : id;
}

/** Input functions and the `type` of their contract. */
const INPUT_TYPES: Readonly<Record<string, NonNullable<InputSpec['type']>>> = {
  'input.int': 'int',
  'input.float': 'float',
  'input.bool': 'bool',
  'input.string': 'string',
  'input.color': 'color',
  'input.source': 'source',
  'input.symbol': 'symbol',
  'input.timeframe': 'timeframe',
  'input.session': 'session',
  'input.time': 'time',
  'input.price': 'price',
  'input.text_area': 'text_area',
  'input.enum': 'enum',
};

/**
 * Reads one `input*` call as the engine's input contract.
 * @param call The call.
 * @param symbols The script's names (for enum titles).
 * @param count Inputs read before it (untitled inputs are numbered).
 * @return The input, or null when its arguments do not bind.
 */
export function readInput(
  call: FoundCall,
  symbols: ScriptSymbols,
  count: number
): InputSpec | null {
  const bound = bindArguments(call.name, call.args);
  if (!bound) return null;
  const defaultText = bound.get('defval') ?? '';
  let value = literal(defaultText);
  let type = INPUT_TYPES[call.name];
  if (!type) {
    // Plain `input(defval)` takes its type from the default.
    if (typeof value === 'boolean') type = 'bool';
    else if (typeof value === 'number') {
      type = /[.eE]/.test(defaultText) ? 'float' : 'int';
    } else if (typeof value === 'string') {
      type = /^(?:#|color\.)/.test(defaultText.trim()) ? 'color' : 'string';
    } else type = 'source';
  }
  if (type === 'source') value = defaultText.trim();
  if (type === 'enum') {
    const [owner = '', member = ''] = defaultText.trim().split('.');
    const item = symbols.enums
      .get(owner)
      ?.members.find(entry => entry.name === member);
    value = item?.title ?? member;
  }
  if (type === 'time') {
    const stamp = /^timestamp\(\s*(["'])(.*)\1\s*\)$/.exec(defaultText.trim());
    if (stamp) value = Date.parse(stamp[2] ?? '');
  }
  const titleValue = literal(bound.get('title') ?? '');
  const title =
    typeof titleValue === 'string'
      ? titleValue
      : type === 'source'
        ? 'Source'
        : `Input ${count + 1}`;
  const spec: InputSpec = {default: value ?? null, title};
  const number = (key: string) => {
    const item = literal(bound.get(key) ?? '');
    return typeof item === 'number' ? item : undefined;
  };
  if (type === 'int' || type === 'float' || type === 'price') {
    const minimum = number('minval');
    const maximum = number('maxval');
    if (minimum !== undefined) spec.minimum = minimum;
    if (maximum !== undefined) spec.maximum = maximum;
    if (!bound.has('options')) {
      spec.step = number('step') ?? (type === 'price' ? 0.1 : 1);
    }
  }
  const options = literal(bound.get('options') ?? '');
  if (type === 'source') {
    spec.options = [...SOURCES];
  } else if (type === 'enum' && bound.has('options')) {
    const owner = defaultText.trim().split('.')[0] ?? '';
    const members = symbols.enums.get(owner)?.members ?? [];
    spec.options = splitTopLevel(
      /^\[(.*)\]$/s.exec((bound.get('options') ?? '').trim())?.[1] ?? ''
    ).map(item => {
      const name = item.split('.')[1] ?? item;
      return members.find(entry => entry.name === name)?.title ?? name;
    });
  } else if (type === 'enum') {
    const owner = defaultText.trim().split('.')[0] ?? '';
    spec.options = (symbols.enums.get(owner)?.members ?? []).map(
      entry => entry.title ?? entry.name
    );
  } else if (Array.isArray(options)) {
    spec.options = options;
  }
  const text = (key: string) => {
    const item = literal(bound.get(key) ?? '');
    return typeof item === 'string' ? item : undefined;
  };
  const group = text('group');
  if (group !== undefined) spec.group = group;
  const tooltip = text('tooltip');
  if (tooltip !== undefined) spec.tooltip = tooltip;
  spec.type = type;
  const inline = text('inline');
  if (inline !== undefined) spec.inline = inline;
  spec.confirm = literal(bound.get('confirm') ?? '') === true;
  spec.display =
    type === 'bool' || type === 'color' ? [] : ['status_line', 'data_window'];
  spec.active_rule = bound.has('active');
  return spec;
}

/**
 * Checks a Pine script without the engine and reads its declaration and
 * inputs (DEMO mode).
 * @param source Pine source.
 * @param role Joseph role the script is saved as.
 * @return Errors, declaration and inputs.
 */
export function checkPine(source: string, role: string): PineCheck {
  const errors: ScriptDiagnostic[] = [];
  const symbols = scriptSymbols(source);
  const calls = findCalls(source);
  const versionMatch = /^\s*\/\/\s*@version\s*=\s*(\d+)/m.exec(source);
  const version = versionMatch ? Number(versionMatch[1]) : 5;
  const declarationCall = calls.find(call =>
    ['indicator', 'strategy', 'library', 'study'].includes(call.name)
  );
  let declaration: PineDeclaration | null = null;
  if (!declarationCall) {
    errors.push({
      severity: 'error',
      message: 'The script must declare indicator(), strategy() or library().',
      line: 1,
      column: 1,
      code: 'PineDeclaration',
    });
  } else {
    const kind =
      declarationCall.name === 'study'
        ? 'indicator'
        : (declarationCall.name as PineDeclaration['kind']);
    const allowed = ROLES[kind] ?? [];
    if (!allowed.includes(role)) {
      errors.push({
        severity: 'error',
        message: `this Pine script declares ${kind}(), which Joseph saves as ${allowed.join(', ')}; it cannot be a ${role}`,
        line: declarationCall.line,
        column: declarationCall.column,
        code: 'PineDeclaration',
      });
    }
    const bound =
      bindArguments(
        kind === 'indicator' ? 'indicator' : kind,
        declarationCall.args
      ) ?? new Map<string, string>();
    const title = literal(bound.get('title') ?? '');
    const shortTitle = literal(bound.get('shorttitle') ?? '');
    const overlay = literal(bound.get('overlay') ?? '');
    const format = literal(bound.get('format') ?? '');
    const precision = literal(bound.get('precision') ?? '');
    declaration = {
      kind,
      version,
      title: typeof title === 'string' ? title : '',
      short_title: typeof shortTitle === 'string' ? shortTitle : '',
      overlay: overlay === true,
      format: format === 'percent' || format === 'volume' ? format : 'price',
      precision: typeof precision === 'number' ? precision : null,
      plots: calls
        .filter(call => call.name === 'plot')
        .map((call, index) => {
          const plotTitle = literal(
            bindArguments('plot', call.args)?.get('title') ?? ''
          );
          return typeof plotTitle === 'string'
            ? plotTitle
            : `Plot ${index + 1}`;
        }),
    };
  }
  for (const call of calls) {
    const message = unknownCall(call, symbols);
    if (message) {
      errors.push({
        severity: 'error',
        message,
        line: call.line,
        column: call.column,
        code: 'PineCompileError',
      });
    }
  }
  const inputs: Record<string, InputSpec> = {};
  let count = 0;
  for (const call of calls) {
    if (call.name !== 'input' && !call.name.startsWith('input.')) continue;
    const spec = readInput(call, symbols, count);
    if (!spec) continue;
    const base = inputId(spec.title ?? '');
    let id = base;
    for (let k = 2; Object.hasOwn(inputs, id); k++) {
      id = `${base}_${k}`;
    }
    inputs[id] = spec;
    count++;
  }
  errors.sort((a, b) => a.line - b.line || a.column - b.column);
  return {errors, declaration, inputs};
}

/**
 * Returns why a call cannot compile, when the editor can tell: an unknown
 * function, or a named argument the built-in does not take.
 * @param call The call.
 * @param symbols The script's names.
 * @return The compiler's message, or null.
 */
function unknownCall(call: FoundCall, symbols: ScriptSymbols): string | null {
  const {name} = call;
  if (
    ['indicator', 'strategy', 'library', 'study'].includes(name) ||
    REFERENCE.keywords.includes(name)
  ) {
    return null;
  }
  const dot = name.indexOf('.');
  const head = dot < 0 ? name : name.slice(0, dot);
  const own =
    symbols.functions.has(name) ||
    symbols.types.has(head) ||
    symbols.enums.has(head) ||
    symbols.imports.has(head) ||
    (dot > 0 && symbols.variables.has(head)) ||
    (dot > 0 &&
      symbols.functions.get(name.slice(name.lastIndexOf('.') + 1))?.method ===
        true);
  if (own) return null;
  if (overloadsOf(name).length === 0) {
    // A method call on a value the editor cannot type (`x.method()`) is
    // left to the compiler; an unknown name or namespace member is not.
    const unknown =
      dot < 0 ||
      (REFERENCE.namespaces.includes(head) && !symbols.variables.has(head));
    return unknown ? `Unknown function "${name}".` : null;
  }
  if (bindArguments(name, call.args) === null) {
    const names = new Set(
      overloadsOf(name).flatMap(overload =>
        overload.params.map(param => paramInfo(param).name)
      )
    );
    for (const arg of call.args) {
      const named = /^([A-Za-z_]\w*)\s*=(?!=)/.exec(arg);
      if (named?.[1] && !names.has(named[1])) {
        return `The "${name}" function does not have an argument with the name "${named[1]}".`;
      }
    }
  }
  return null;
}
