/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Reads the names a Pine script declares, for completion,
 * signature help and hovers: its functions and methods with their
 * parameters and `//@function`, `//@param` and `//@returns` notes, its
 * user-defined types with their fields, its enums with their members, its
 * variables with their declared or evident type, and its library imports.
 * It reads lines with patterns, as an editor must while the script is
 * being typed and may not parse; the compiler is the authority.
 */

import {returnedType} from './pine-reference';

/** One parameter of a script's function. */
export interface UserParam {
  /** Parameter name. */
  name: string;
  /** Declared type, or '' when none is written. */
  type: string;
  /** Default value text, or null when the argument is required. */
  defaultValue: string | null;
  /** Its `//@param` note, or ''. */
  doc: string;
}

/** A function or method the script declares. */
export interface UserFunction {
  /** Function name. */
  name: string;
  /** Parameters in order; a method's first one is its receiver. */
  params: UserParam[];
  /** Whether it is a `method`. */
  method: boolean;
  /** Whether it is `export`ed (libraries). */
  exported: boolean;
  /** Its `//@function` note, or ''. */
  doc: string;
  /** Its `//@returns` note, or ''. */
  returns: string;
  /** 1-based line of its header. */
  line: number;
}

/** One field of a user-defined type. */
export interface UserField {
  /** Field name. */
  name: string;
  /** Field type. */
  type: string;
  /** Default value text, or null. */
  defaultValue: string | null;
  /** Its `//@field` note, or ''. */
  doc: string;
}

/** A user-defined type. */
export interface UserType {
  /** Type name. */
  name: string;
  /** Fields in order. */
  fields: UserField[];
  /** Its `//@type` note, or ''. */
  doc: string;
  /** 1-based line of its header. */
  line: number;
}

/** An enum and its members. */
export interface UserEnum {
  /** Enum name. */
  name: string;
  /** Members in order, with their titles when given. */
  members: Array<{name: string; title: string | null}>;
  /** Its `//@enum` note, or ''. */
  doc: string;
  /** 1-based line of its header. */
  line: number;
}

/** A variable the script declares. */
export interface UserVariable {
  /** Variable name. */
  name: string;
  /** Declared or evident type (`float`, `MyType`, `array`), or ''. */
  type: string;
  /** Its `//@variable` note, or ''. */
  doc: string;
  /** 1-based line of its declaration. */
  line: number;
}

/** Everything a script declares. */
export interface ScriptSymbols {
  /** Functions and methods by name (the last declaration wins). */
  functions: Map<string, UserFunction>;
  /** User-defined types by name. */
  types: Map<string, UserType>;
  /** Enums by name. */
  enums: Map<string, UserEnum>;
  /** Variables by name (the first declaration wins). */
  variables: Map<string, UserVariable>;
  /** Library import paths by alias. */
  imports: Map<string, string>;
}

/** Notes of the annotations above a declaration. */
interface Notes {
  /** `//@function`, `//@type`, `//@enum` or `//@variable` text. */
  summary: string;
  /** `//@param name text` notes by name. */
  params: Map<string, string>;
  /** `//@field name text` notes by name. */
  fields: Map<string, string>;
  /** `//@returns` text. */
  returns: string;
}

/**
 * Returns empty notes.
 * @return Notes without text.
 */
function noNotes(): Notes {
  return {summary: '', params: new Map(), fields: new Map(), returns: ''};
}

/**
 * Splits text at top-level commas, outside brackets, generics and strings.
 * @param text Such as `float a, array<int> b = array.new<int>(), c = "x,y"`.
 * @return The parts, trimmed.
 */
export function splitTopLevel(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let quote: string | null = null;
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote !== null) {
      if (ch === '\\') i++;
      else if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '(' || ch === '[' || ch === '{' || ch === '<') {
      depth++;
    } else if (ch === ')' || ch === ']' || ch === '}' || ch === '>') {
      depth = Math.max(0, depth - 1);
    } else if (ch === ',' && depth === 0) {
      parts.push(text.slice(start, i).trim());
      start = i + 1;
    }
  }
  const last = text.slice(start).trim();
  if (last !== '' || parts.length > 0) parts.push(last);
  return parts;
}

/** A type written before a name: qualifier, generic or dotted. */
const TYPE = String.raw`(?:(?:const|simple|series)\s+)?[A-Za-z_][\w.]*(?:<[^>]*>)?(?:\[\])?`;

/**
 * Reads one declared parameter or field: `[type] name [= default]`.
 * @param text Its text.
 * @return Name, type and default, or null when it is not one.
 */
function readTyped(
  text: string
): {name: string; type: string; defaultValue: string | null} | null {
  const match = new RegExp(
    String.raw`^(?:(${TYPE})\s+)?([A-Za-z_]\w*)\s*(?:=\s*(.*))?$`
  ).exec(text.trim());
  if (!match) return null;
  return {
    type: (match[1] ?? '').replace(/^(?:const|simple|series)\s+/, ''),
    name: match[2] ?? '',
    defaultValue: match[3]?.trim() ?? null,
  };
}

/** Keywords that never name a variable. */
const NOT_NAMES = new Set([
  'if',
  'else',
  'for',
  'while',
  'switch',
  'import',
  'export',
  'method',
  'type',
  'enum',
  'return',
  'and',
  'or',
  'not',
  'true',
  'false',
  'na',
]);

/**
 * Returns the evident type of an initializer: a user type's `new`, a
 * built-in call's returned type, or a literal's type.
 * @param expr Initializer text.
 * @param types User-defined type names.
 * @return The type, or ''.
 */
export function evidentType(expr: string, types: ReadonlySet<string>): string {
  const text = expr.trim();
  const call = /^([A-Za-z_][\w.]*)(?:<[^>]*>)?\s*\(/.exec(text);
  if (call) {
    const name = call[1] ?? '';
    const dot = name.lastIndexOf('.');
    if (dot > 0 && name.slice(dot + 1) === 'new') {
      const owner = name.slice(0, dot);
      if (types.has(owner)) return owner;
    }
    if (types.has(name)) return name;
    return returnedType(name) ?? '';
  }
  if (/^-?\d+$/.test(text)) return 'int';
  if (/^-?(?:\d+\.\d*|\.\d+)(?:[eE][-+]?\d+)?$/.test(text)) return 'float';
  if (/^(?:true|false)$/.test(text)) return 'bool';
  if (/^["']/.test(text)) return 'string';
  if (/^#[0-9a-fA-F]{6}/.test(text) || /^color\./.test(text)) return 'color';
  return '';
}

/**
 * Reads the names a Pine script declares.
 * @param source Pine source.
 * @return Its functions, types, enums, variables and imports.
 */
export function scriptSymbols(source: string): ScriptSymbols {
  const out: ScriptSymbols = {
    functions: new Map(),
    types: new Map(),
    enums: new Map(),
    variables: new Map(),
    imports: new Map(),
  };
  const lines = source.split(/\r\n|\r|\n/);
  let notes = noNotes();
  // The type or enum whose indented body is being read.
  let body:
    | {kind: 'type'; item: UserType; fields: Map<string, string>}
    | {kind: 'enum'; item: UserEnum}
    | null = null;
  const typeNames = new Set<string>();
  for (const text of lines) {
    const type = /^(?:export\s+)?type\s+([A-Za-z_]\w*)/.exec(text);
    if (type?.[1]) typeNames.add(type[1]);
  }
  /**
   * Records a variable unless one of that name is known.
   * @param name Variable name.
   * @param declared Declared type, or ''.
   * @param init Initializer text, or ''.
   * @param line 1-based line.
   */
  const variable = (
    name: string,
    declared: string,
    init: string,
    line: number
  ) => {
    if (NOT_NAMES.has(name) || out.variables.has(name)) return;
    out.variables.set(name, {
      name,
      type: declared.replace(/<.*$/, '') || evidentType(init, typeNames),
      doc: notes.summary,
      line,
    });
  };
  lines.forEach((raw, index) => {
    const line = index + 1;
    const text = raw.replace(/\s+$/, '');
    const annotation = /^\s*\/\/\s*@(\w+)\s*(.*)$/.exec(text);
    if (annotation) {
      const [, tag = '', rest = ''] = annotation;
      if (['function', 'type', 'enum', 'variable'].includes(tag)) {
        notes.summary = rest;
      } else if (tag === 'param' || tag === 'field') {
        const [name = '', ...words] = rest.split(/\s+/);
        notes[tag === 'param' ? 'params' : 'fields'].set(name, words.join(' '));
      } else if (tag === 'returns') {
        notes.returns = rest;
      }
      return;
    }
    const code = text.replace(/\/\/.*$/, '');
    if (code.trim() === '') return;
    const indented = /^\s/.test(code);
    if (body && indented) {
      if (body.kind === 'type') {
        const field = readTyped(code);
        if (field) {
          body.item.fields.push({
            ...field,
            doc: body.fields.get(field.name) ?? '',
          });
        }
      } else {
        const member = /^\s+([A-Za-z_]\w*)\s*(?:=\s*["'](.*)["'])?/.exec(code);
        if (member?.[1]) {
          body.item.members.push({name: member[1], title: member[2] ?? null});
        }
      }
      return;
    }
    if (!indented) body = null;
    const typeHeader = /^(?:export\s+)?type\s+([A-Za-z_]\w*)/.exec(code);
    if (typeHeader?.[1]) {
      const item: UserType = {
        name: typeHeader[1],
        fields: [],
        doc: notes.summary,
        line,
      };
      out.types.set(item.name, item);
      body = {kind: 'type', item, fields: notes.fields};
      notes = noNotes();
      return;
    }
    const enumHeader = /^(?:export\s+)?enum\s+([A-Za-z_]\w*)/.exec(code);
    if (enumHeader?.[1]) {
      const item: UserEnum = {
        name: enumHeader[1],
        members: [],
        doc: notes.summary,
        line,
      };
      out.enums.set(item.name, item);
      body = {kind: 'enum', item};
      notes = noNotes();
      return;
    }
    const importLine =
      /^import\s+([\w-]+\/[\w-]+\/\d+)(?:\s+as\s+([A-Za-z_]\w*))?/.exec(code);
    if (importLine?.[1]) {
      const path = importLine[1];
      out.imports.set(importLine[2] ?? path.split('/')[1] ?? path, path);
      notes = noNotes();
      return;
    }
    const fn =
      /^\s*(export\s+)?(method\s+)?([A-Za-z_]\w*)\s*\((.*)\)\s*=>/.exec(code);
    if (fn?.[3] && !NOT_NAMES.has(fn[3])) {
      const params = splitTopLevel(fn[4] ?? '').flatMap(part => {
        const param = readTyped(part);
        return param
          ? [{...param, doc: notes.params.get(param.name) ?? ''}]
          : [];
      });
      out.functions.set(fn[3], {
        name: fn[3],
        params,
        method: Boolean(fn[2]),
        exported: Boolean(fn[1]),
        doc: notes.summary,
        returns: notes.returns,
        line,
      });
      for (const param of params) {
        variable(param.name, param.type, '', line);
      }
      notes = noNotes();
      return;
    }
    const tuple = /^\s*\[([^\]]*)\]\s*=(?!=)/.exec(code);
    if (tuple) {
      for (const name of splitTopLevel(tuple[1] ?? '')) {
        if (/^[A-Za-z_]\w*$/.test(name)) variable(name, '', '', line);
      }
      notes = noNotes();
      return;
    }
    const loop = /^\s*for\s+(?:\[([^\]]*)\]|([A-Za-z_]\w*))\s*(?:=|in\b)/.exec(
      code
    );
    if (loop) {
      const names = loop[1] ? splitTopLevel(loop[1]) : [loop[2] ?? ''];
      for (const name of names) {
        if (/^[A-Za-z_]\w*$/.test(name)) variable(name, '', '', line);
      }
      return;
    }
    const declaration = new RegExp(
      String.raw`^\s*(?:(?:var|varip)\s+)?(?:(${TYPE})\s+)?([A-Za-z_]\w*)\s*=(?!=)\s*(.*)$`
    ).exec(code);
    if (declaration?.[2]) {
      const declared = (declaration[1] ?? '').replace(
        /^(?:const|simple|series)\s+/,
        ''
      );
      // `if x = …` is not Pine; a keyword in the type slot means this is
      // not a declaration.
      if (!NOT_NAMES.has(declared) && !['var', 'varip'].includes(declared)) {
        variable(declaration[2], declared, declaration[3] ?? '', line);
      }
    }
    notes = noNotes();
  });
  return out;
}

/**
 * Formats a script's function as a signature.
 * @param fn The function.
 * @return Such as `band(float src, int length = 20)`.
 */
export function userSignature(fn: UserFunction): string {
  const params = fn.params
    .map(
      param =>
        `${param.type ? `${param.type} ` : ''}${param.name}${
          param.defaultValue !== null ? ` = ${param.defaultValue}` : ''
        }`
    )
    .join(', ');
  return `${fn.method ? 'method ' : ''}${fn.name}(${params})`;
}
