/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Pine Script v6 reference the editor reads: every
 * built-in function overload with its parameters and types, methods,
 * variables, constants, keywords, types and annotations. The data is
 * `pine-builtins.json`, generated from the engine's signature table
 * (`crates/pine/src/check/v6.sigs`) by `scripts/pine-builtins.mjs`; this
 * module looks names up in it and formats signatures and hover text.
 */

import data from './pine-builtins.json';

/** One parameter: its name (with `?` when optional) and accepted types. */
export type PineParam = readonly string[];

/** One overload of a built-in function. */
export interface PineOverload {
  /** Returned qualified type, such as `series float` or `void`. */
  readonly returns: string;
  /** Parameters as `[name, types]`; an optional name ends in `?`. */
  readonly params: readonly PineParam[];
  /** Generic placeholder of the name, such as `<type>`, if any. */
  readonly generic?: string;
}

/** The whole reference. */
export interface PineReference {
  /** Language keywords. */
  readonly keywords: readonly string[];
  /** Type names and qualifiers. */
  readonly types: readonly string[];
  /** Compiler annotations, such as `@version=`. */
  readonly annotations: readonly string[];
  /** Built-in namespaces. */
  readonly namespaces: readonly string[];
  /** Overloads by function name. */
  readonly functions: Readonly<Record<string, readonly PineOverload[]>>;
  /** Methods by name, as `[function, receiver type]` pairs. */
  readonly methods: Readonly<Record<string, ReadonlyArray<readonly string[]>>>;
  /** Variable types by name. */
  readonly variables: Readonly<Record<string, string>>;
  /** Constant types by name. */
  readonly constants: Readonly<Record<string, string>>;
}

/** The generated reference. */
export const REFERENCE: PineReference = data;

/** Kind of a built-in name. */
export type PineNameKind =
  'function' | 'variable' | 'constant' | 'namespace' | 'type' | 'keyword';

/** One parameter as signature help and completion show it. */
export interface ParamInfo {
  /** Parameter name. */
  name: string;
  /** Accepted qualified types. */
  type: string;
  /** Whether the argument may be left out. */
  optional: boolean;
}

/**
 * Splits a reference parameter into its parts.
 * @param param `[name, types]` with `?` marking an optional name.
 * @return The parameter.
 */
export function paramInfo(param: PineParam): ParamInfo {
  const raw = param[0] ?? '';
  const optional = raw.endsWith('?');
  return {
    name: optional ? raw.slice(0, -1) : raw,
    type: param[1] ?? '',
    optional,
  };
}

/**
 * Returns the overloads of a built-in function.
 * @param name Function name such as `ta.sma` (a generic name such as
 *     `array.new<float>` reads as `array.new`).
 * @return Its overloads, or an empty list.
 */
export function overloadsOf(name: string): readonly PineOverload[] {
  const key = name.replace(/<[^>]*>$/, '');
  return Object.hasOwn(REFERENCE.functions, key)
    ? (REFERENCE.functions[key] ?? [])
    : [];
}

/**
 * Drops the qualifiers from a qualified type text.
 * @param text Such as `series int/float` or `simple int, series float`.
 * @return Such as `int/float`.
 */
function unqualified(text: string): string {
  return text.replace(/\b(const|input|simple|series) /g, '');
}

/**
 * Returns the overloads worth showing: of overloads that differ only in
 * qualifiers (`const`, `input`, `simple`, `series` variants of one call)
 * the last one, which accepts the most.
 * @param overloads Overloads of one function.
 * @return Distinct overloads, in reference order.
 */
export function distinctOverloads(
  overloads: readonly PineOverload[]
): PineOverload[] {
  const byShape = new Map<string, PineOverload>();
  for (const overload of overloads) {
    const shape = JSON.stringify([
      unqualified(overload.returns),
      overload.params.map(param => [param[0], unqualified(param[1] ?? '')]),
    ]);
    const kept = byShape.get(shape);
    // Series variants accept the weaker qualifiers too.
    if (!kept || overload.returns.startsWith('series')) {
      byShape.set(shape, overload);
    }
  }
  return [...byShape.values()];
}

/**
 * Formats one overload as a call signature.
 * @param name Function name.
 * @param overload Its overload.
 * @return Such as `ta.sma(source: series int/float, length: series int) →
 *     series float`.
 */
export function signatureText(name: string, overload: PineOverload): string {
  const params = overload.params
    .map(param => {
      const info = paramInfo(param);
      return `${info.name}${info.optional ? '?' : ''}: ${info.type}`;
    })
    .join(', ');
  return `${name}${overload.generic ?? ''}(${params}) → ${overload.returns}`;
}

/**
 * Tells what a built-in name is.
 * @param name Name, dotted or not.
 * @return Its kind, or null when the reference does not list it.
 */
export function builtinKind(name: string): PineNameKind | null {
  if (overloadsOf(name).length > 0) return 'function';
  if (Object.hasOwn(REFERENCE.variables, name)) return 'variable';
  if (Object.hasOwn(REFERENCE.constants, name)) return 'constant';
  if (REFERENCE.types.includes(name)) return 'type';
  if (REFERENCE.namespaces.includes(name)) return 'namespace';
  if (REFERENCE.keywords.includes(name)) return 'keyword';
  return null;
}

/** Address of TradingView's public v6 reference manual. */
const MANUAL = 'https://www.tradingview.com/pine-script-reference/v6/';

/**
 * Returns the manual anchor of a built-in name.
 * @param name Built-in name.
 * @param kind What it is.
 * @return Address of its entry in TradingView's v6 reference.
 */
export function manualLink(name: string, kind: PineNameKind): string {
  const prefix: Record<PineNameKind, string> = {
    function: 'fun',
    variable: 'var',
    constant: 'const',
    namespace: 'var',
    type: 'type',
    keyword: 'kw',
  };
  return `${MANUAL}#${prefix[kind]}_${name}`;
}

/** What a hover or completion shows for a name. */
export interface NameDoc {
  /** The name. */
  name: string;
  /** What it is. */
  kind: PineNameKind;
  /** Signatures (functions) or the type (variables, constants). */
  lines: string[];
  /** Manual address, for built-ins. */
  link: string | null;
}

/**
 * Documents a built-in name from the reference.
 * @param name Name, dotted or not.
 * @return Its documentation, or null when the reference does not list it.
 */
export function builtinDoc(name: string): NameDoc | null {
  const kind = builtinKind(name);
  if (kind === null) return null;
  let lines: string[];
  if (kind === 'function') {
    lines = distinctOverloads(overloadsOf(name)).map(overload =>
      signatureText(name, overload)
    );
  } else if (kind === 'variable') {
    lines = [`${name}: ${REFERENCE.variables[name] ?? ''}`];
  } else if (kind === 'constant') {
    lines = [`${name}: ${REFERENCE.constants[name] ?? ''}`];
  } else if (kind === 'namespace') {
    const members = namespaceMembers(name).length;
    lines = [`Namespace with ${members} built-in members`];
  } else {
    lines = [kind === 'type' ? `Type ${name}` : `Keyword ${name}`];
  }
  return {name, kind, lines, link: manualLink(name, kind)};
}

/** One member of a namespace. */
export interface NamespaceMember {
  /** Full dotted name. */
  name: string;
  /** Function, variable or constant. */
  kind: 'function' | 'variable' | 'constant';
}

/** Members of each namespace, built on first use. */
let membersByNamespace: Map<string, NamespaceMember[]> | null = null;

/**
 * Lists the members of a built-in namespace.
 * @param namespace Namespace such as `ta` or `chart.point`.
 * @return Its direct and nested members, sorted by name.
 */
export function namespaceMembers(namespace: string): NamespaceMember[] {
  if (!membersByNamespace) {
    const map = new Map<string, NamespaceMember[]>();
    const add = (name: string, kind: NamespaceMember['kind']) => {
      const dot = name.lastIndexOf('.');
      if (dot < 0) return;
      // Every prefix is a namespace: `chart.point.new` is in `chart` and
      // `chart.point`.
      for (let at = name.indexOf('.'); at > 0; at = name.indexOf('.', at + 1)) {
        const prefix = name.slice(0, at);
        map.set(prefix, [...(map.get(prefix) ?? []), {name, kind}]);
      }
    };
    for (const name of Object.keys(REFERENCE.functions)) {
      add(name, 'function');
    }
    for (const name of Object.keys(REFERENCE.variables)) {
      add(name, 'variable');
    }
    for (const name of Object.keys(REFERENCE.constants)) {
      add(name, 'constant');
    }
    for (const list of map.values()) {
      list.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    }
    membersByNamespace = map;
  }
  return membersByNamespace.get(namespace) ?? [];
}

/**
 * Lists the methods that apply to a receiver type.
 * @param type Base type such as `array`, `label` or `matrix`.
 * @return Method names with the function each calls, sorted by name.
 */
export function methodsOf(type: string): Array<{name: string; fn: string}> {
  const out: Array<{name: string; fn: string}> = [];
  for (const [name, pairs] of Object.entries(REFERENCE.methods)) {
    for (const pair of pairs) {
      const receivers = (pair[1] ?? '').split('/');
      if (receivers.includes(type)) out.push({name, fn: pair[0] ?? ''});
    }
  }
  return out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

/**
 * Returns the base type a built-in function returns.
 * @param name Function name.
 * @return Such as `label`, `array` or `float`, or null when unknown.
 */
export function returnedType(name: string): string | null {
  const first = overloadsOf(name)[0];
  if (!first) return null;
  return baseTypeOf(first.returns);
}

/**
 * Returns the base type of a qualified type text.
 * @param text Such as `series label`, `array<float>` or `simple int`.
 * @return Such as `label`, `array` or `int`.
 */
export function baseTypeOf(text: string): string {
  return unqualified(text).trim().replace(/<.*$/, '').replace(/\[\]$/, '');
}
