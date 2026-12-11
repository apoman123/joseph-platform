/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Pine Script language mode: token styles, indentation
 * after block lines, comment toggling, completion (built-ins, namespace
 * members, the script's own names, named arguments, annotations), signature
 * help, hover docs, and the reference generated from the engine's
 * signature table.
 */

import {execFileSync} from 'node:child_process';
import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {
  CompletionContext,
  type CompletionResult,
} from '@codemirror/autocomplete';
import {toggleComment} from '@codemirror/commands';
import {getIndentation, indentUnit} from '@codemirror/language';
import {EditorSelection, EditorState} from '@codemirror/state';
import {describe, expect, it} from 'vitest';
import {
  activeParameter,
  callAt,
  describeName,
  inCommentOrString,
  nameAt,
  pine,
  pineCompletions,
  pineNameStyle,
  pineTokens,
  renderSignatureHelp,
  signaturesOf,
} from './pine-language';
import {
  builtinDoc,
  distinctOverloads,
  methodsOf,
  namespaceMembers,
  overloadsOf,
  signatureText,
} from './pine-reference';
import {scriptSymbols} from './pine-symbols';

/** Root of the web app. */
const WEB = join(__dirname, '..', '..', '..');

/**
 * Returns the styled tokens of one line, without whitespace.
 * @param line Pine line.
 * @return `[text, style]` pairs.
 */
function styled(line: string): Array<[string, string | null]> {
  return (pineTokens([line])[0] ?? []).filter(([text]) => text.trim() !== '');
}

/**
 * Runs the completion source at the end of a document, or at `|`.
 * @param doc Document; a `|` marks the cursor and is removed.
 * @param explicit Whether completion was asked for (Ctrl+Space).
 * @return The result, or null.
 */
function complete(doc: string, explicit = false): CompletionResult | null {
  const at = doc.indexOf('|');
  const text = at < 0 ? doc : doc.slice(0, at) + doc.slice(at + 1);
  const state = EditorState.create({doc: text, extensions: [pine()]});
  const pos = at < 0 ? text.length : at;
  return pineCompletions(new CompletionContext(state, pos, explicit));
}

/**
 * Returns the labels of a completion result.
 * @param result Completion result.
 * @return Labels in order.
 */
function labels(result: CompletionResult | null): string[] {
  return result?.options.map(option => option.label) ?? [];
}

describe('Pine tokenizer', () => {
  it('styles keywords, built-ins, literals and comments', () => {
    expect(styled('avg = ta.sma(close, 20) // mean')).toEqual([
      ['avg', 'variableName'],
      ['=', 'operator'],
      ['ta.sma', 'variableName.function.standard'],
      ['(', 'bracket'],
      ['close', 'variableName.standard'],
      [',', 'punctuation'],
      ['20', 'number'],
      [')', 'bracket'],
      ['// mean', 'lineComment'],
    ]);
    expect(styled('//@version=6')).toEqual([['//@version=6', 'meta']]);
    expect(styled('if x and not na(y)').map(([, style]) => style)).toEqual([
      'keyword',
      'variableName',
      'keyword',
      'keyword',
      'null',
      'bracket',
      'variableName',
      'bracket',
    ]);
    expect(styled('c = color.red')[2]).toEqual([
      'color.red',
      'variableName.constant',
    ]);
    expect(styled('s = "a \\" b"')[2]).toEqual(['"a \\" b"', 'string']);
    expect(styled('k = #ff000080')[2]).toEqual(['#ff000080', 'color']);
  });

  it('separates the declaration call, qualifiers and types', () => {
    expect(pineNameStyle('indicator', true)).toBe('keyword');
    expect(pineNameStyle('library', true)).toBe('keyword');
    expect(pineNameStyle('float', false)).toBe('typeName');
    expect(pineNameStyle('series', false)).toBe('typeName');
    expect(pineNameStyle('bar_index', false)).toBe('variableName.standard');
    expect(pineNameStyle('ta', false)).toBe('namespace');
    expect(pineNameStyle('mine', true)).toBe('variableName.function');
    expect(styled('array<float> levels = array.new<float>()')[0]).toEqual([
      'array',
      'typeName',
    ]);
    expect(styled('simple int n = 3')[0]).toEqual(['simple', 'typeName']);
    expect(styled('method twice(float x) => x * 2')[0]).toEqual([
      'method',
      'keyword',
    ]);
  });

  it('styles the script’s own types after their declaration', () => {
    const lines = pineTokens([
      'type Pivot',
      '    float price',
      'Pivot p = Pivot.new(1.0)',
    ]).map(line => line.filter(([text]) => text.trim() !== ''));
    expect(lines[0]?.[1]).toEqual(['Pivot', 'typeName']);
    expect(lines[2]?.[0]).toEqual(['Pivot', 'typeName']);
    expect(lines[2]?.[3]).toEqual(['Pivot.new', 'variableName.function']);
  });

  it('indents after block lines and dedents else', () => {
    const state = EditorState.create({
      doc: 'f(x) =>\n\nif close > open\n\nelse\nplot(close)\n',
      extensions: [pine(), indentUnit.of('    ')],
    });
    const at = (line: number) =>
      getIndentation(state, state.doc.line(line).from);
    expect(at(2)).toBe(4);
    expect(at(4)).toBe(4);
    expect(at(5)).toBe(0);
    expect(at(6)).toBe(4);
  });

  it('indents the bodies of types, enums, loops and switches', () => {
    const state = EditorState.create({
      doc: 'type Bar\n\nenum Side\n\nfor i = 0 to 9\n\nswitch\n\n',
      extensions: [pine(), indentUnit.of('    ')],
    });
    for (const line of [2, 4, 6, 8]) {
      expect(getIndentation(state, state.doc.line(line).from)).toBe(4);
    }
  });

  it('toggles // comments', () => {
    let state = EditorState.create({
      doc: 'plot(close)',
      extensions: [pine()],
      selection: EditorSelection.cursor(0),
    });
    toggleComment({
      state,
      dispatch: transaction => {
        state = transaction.state;
      },
    });
    expect(state.doc.toString()).toBe('// plot(close)');
  });
});

describe('Pine completion', () => {
  it('completes namespace members after the dot, never in comments', () => {
    const result = complete('myLen = 5\nta.sm');
    expect(result?.from).toBe('myLen = 5\nta.'.length);
    expect(labels(result)).toContain('sma');
    expect(labels(result)).not.toContain('close');
    expect(complete('// ta.sm')).toBeNull();
    expect(complete('x = "ta.sm')).toBeNull();
    expect(inCommentOrString('x = "a // b', '//')).toBe(true);
    expect(inCommentOrString('x = "a" // b', '//')).toBe(true);
    expect(inCommentOrString('x = "a" + b', '//')).toBe(false);
  });

  it('lists every member of a namespace with its signature', () => {
    const result = complete('x = input.');
    const names = labels(result);
    for (const kind of [
      'int',
      'float',
      'bool',
      'string',
      'color',
      'source',
      'timeframe',
      'symbol',
      'session',
      'time',
      'price',
      'text_area',
      'enum',
    ]) {
      expect(names).toContain(kind);
    }
    const sma = complete('ta.sm')?.options.find(item => item.label === 'sma');
    expect(sma?.detail).toBe('(source, length)');
    expect(sma?.type).toBe('function');
    const nested = labels(complete('p = chart.'));
    expect(nested).toContain('point');
    expect(labels(complete('p = chart.point.'))).toContain('from_time');
    expect(labels(complete('c = color.'))).toContain('red');
  });

  it('completes the script’s functions, variables, types and enums', () => {
    const doc = [
      '//@version=6',
      'indicator("Demo")',
      '//@function Doubles a value.',
      'double(float x) => x * 2',
      'type Pivot',
      '    float price = na',
      '    int at',
      'enum Mode',
      '    fast = "Fast"',
      '    slow',
      'var Pivot last = Pivot.new()',
      'basis = ta.sma(close, 20)',
      'levels = array.new<float>()',
      '',
    ].join('\n');
    const top = labels(complete(`${doc}d`));
    expect(top).toEqual(
      expect.arrayContaining(['double', 'basis', 'last', 'Pivot', 'Mode'])
    );
    expect(top).toEqual(expect.arrayContaining(['plot', 'close', 'if']));
    expect(labels(complete(`${doc}last.`))).toEqual(['price', 'at']);
    expect(labels(complete(`${doc}Mode.`))).toEqual(['fast', 'slow']);
    expect(labels(complete(`${doc}Pivot.`))).toEqual(['new', 'copy']);
    const methods = labels(complete(`${doc}levels.`));
    expect(methods).toEqual(expect.arrayContaining(['push', 'get', 'size']));
  });

  it('completes named arguments inside a call', () => {
    const names = labels(complete('plot(close, |)', true));
    expect(names).toEqual(
      expect.arrayContaining(['title = ', 'color = ', 'linewidth = '])
    );
    const used = labels(complete('plot(close, title = "x", co|)'));
    expect(used).not.toContain('title = ');
    expect(used).toContain('color = ');
    const own = labels(
      complete('band(float src, int n = 2) => src\nband(|)', true)
    );
    expect(own).toEqual(expect.arrayContaining(['src = ', 'n = ']));
  });

  it('completes annotations after //@', () => {
    const result = complete('//@ver');
    expect(result?.from).toBe(2);
    expect(labels(result)).toEqual(
      expect.arrayContaining(['@version=', '@function', '@param'])
    );
    const version = result?.options.find(item => item.label === '@version=');
    expect(version?.apply).toBe('@version=6');
  });
});

describe('Pine signature help', () => {
  it('finds the call and argument under the cursor', () => {
    const text = 'x = ta.sma(close, math.max(1, 2), ';
    expect(callAt(text, text.length)).toMatchObject({
      name: 'ta.sma',
      argument: 2,
      named: null,
      empty: true,
    });
    const nested = 'x = ta.sma(close, math.max(1, ';
    expect(callAt(nested, nested.length)).toMatchObject({
      name: 'math.max',
      argument: 1,
    });
    const named = 'plot(close, title = "a,b", color = ';
    expect(callAt(named, named.length)).toMatchObject({
      name: 'plot',
      argument: 2,
      named: 'color',
      used: ['title', 'color'],
    });
    expect(callAt('plot(close) // (', 16)).toBeNull();
    expect(callAt('x = [1, ', 8)).toBeNull();
    const generic = 'a = array.new<float>(';
    expect(callAt(generic, generic.length)?.name).toBe('array.new');
  });

  it('picks the overload and parameter of the argument', () => {
    const symbols = scriptSymbols('');
    const sma = signaturesOf('ta.sma', symbols);
    expect(sma).toHaveLength(1);
    expect(sma[0]?.params.map(param => param.name)).toEqual([
      'source',
      'length',
    ]);
    expect(activeParameter(sma, {argument: 1, named: null, used: []})).toEqual({
      signature: 0,
      param: 1,
    });
    const plot = signaturesOf('plot', symbols);
    expect(
      activeParameter(plot, {argument: 1, named: 'linewidth', used: []}).param
    ).toBe(plot[0]?.params.findIndex(param => param.name === 'linewidth'));
    const dom = renderSignatureHelp(sma, {
      name: 'ta.sma',
      open: 0,
      argument: 1,
      named: null,
      used: [],
      empty: true,
    });
    expect(dom.textContent).toBe(
      'ta.sma(source: series int/float, length: series int) → series float'
    );
    expect(dom.querySelector('.cm-pine-signature__active')?.textContent).toBe(
      'length: series int'
    );
  });

  it('shows the script’s functions, type constructors and methods', () => {
    const symbols = scriptSymbols(
      [
        '//@function Widens a band.',
        '//@param src Source series.',
        'band(float src, int n = 2) => src * n',
        'type Pivot',
        '    float price',
        '    int at = 0',
        'levels = array.new<float>()',
      ].join('\n')
    );
    const band = signaturesOf('band', symbols)[0];
    expect(band?.params).toEqual([
      {name: 'src', type: 'float', optional: false},
      {name: 'n', type: 'int', optional: true},
    ]);
    expect(band?.docs[0]).toBe('Source series.');
    expect(
      signaturesOf('Pivot.new', symbols)[0]?.params.map(param => param.name)
    ).toEqual(['price', 'at']);
    // `levels.push(x)` is `array.push(levels, x)` without its receiver.
    expect(
      signaturesOf('levels.push', symbols)[0]?.params.map(param => param.name)
    ).toEqual(['value']);
  });
});

describe('Pine hover docs', () => {
  it('documents built-ins from the signature table', () => {
    expect(nameAt('x = ta.sma(close, 3)', 8)).toEqual({
      name: 'ta.sma',
      from: 4,
      to: 10,
    });
    expect(nameAt('x = ta.sma(close, 3)', 5)?.name).toBe('ta');
    const sma = builtinDoc('ta.sma');
    expect(sma?.kind).toBe('function');
    expect(sma?.lines).toEqual([
      'ta.sma(source: series int/float, length: series int) → series float',
    ]);
    expect(sma?.link).toContain('#fun_ta.sma');
    expect(builtinDoc('close')?.lines).toEqual(['close: series float']);
    expect(builtinDoc('color.red')?.lines).toEqual(['color.red: const color']);
    expect(builtinDoc('ta')?.kind).toBe('namespace');
    expect(builtinDoc('nonsense')).toBeNull();
  });

  it('documents the script’s names with their annotations', () => {
    const symbols = scriptSymbols(
      [
        '//@function Doubles a value.',
        '//@param x The value.',
        '//@returns Twice x.',
        'double(float x) => x * 2',
        '//@type A swing point.',
        '//@field price Its price.',
        'type Pivot',
        '    float price',
        'Pivot p = Pivot.new(1)',
        'enum Mode',
        '    fast = "Fast"',
      ].join('\n')
    );
    expect(describeName('double', symbols)).toMatchObject({
      kind: 'function',
      lines: ['double(float x)'],
      notes: ['Doubles a value.', 'x: The value.', 'Returns Twice x.'],
    });
    expect(describeName('Pivot', symbols)?.notes).toEqual(['A swing point.']);
    expect(describeName('p.price', symbols)).toMatchObject({
      lines: ['Pivot.price: float'],
      notes: ['Its price.'],
    });
    expect(describeName('Mode.fast', symbols)?.lines).toEqual([
      'Mode.fast "Fast"',
    ]);
    expect(describeName('p', symbols)?.lines).toEqual(['p: Pivot']);
  });
});

describe('Pine reference', () => {
  it('reads every overload, method, variable and constant', () => {
    expect(overloadsOf('input.int')).toHaveLength(2);
    expect(overloadsOf('array.new<float>')[0]?.generic).toBe('<type>');
    expect(distinctOverloads(overloadsOf('math.abs')).length).toBeLessThan(
      overloadsOf('math.abs').length
    );
    const first = overloadsOf('ta.crossover')[0];
    expect(first && signatureText('ta.crossover', first)).toBe(
      'ta.crossover(source1: series int/float, source2: series int/float) → series bool'
    );
    expect(methodsOf('label').map(item => item.name)).toContain('set_text');
    expect(namespaceMembers('barstate').map(item => item.name)).toContain(
      'barstate.isconfirmed'
    );
  });

  it('keeps the generated reference in step with the signature table', () => {
    const table = join(
      WEB,
      '..',
      '..',
      '..',
      'crates',
      'pine',
      'src',
      'check',
      'v6.sigs'
    );
    if (!existsSync(table)) return;
    const functions = readFileSync(table, 'utf8')
      .split('\n')
      .filter(line => line.startsWith('f\t'))
      .map(line => (line.split('\t')[1] ?? '').replace(/<[^>]*>$/, ''));
    for (const name of functions) {
      expect(overloadsOf(name).length).toBeGreaterThan(0);
    }
    // Exits non-zero, failing the test, when the JSON is stale.
    execFileSync('node', [
      join(WEB, 'scripts', 'pine-builtins.mjs'),
      '--check',
    ]);
  });
});
