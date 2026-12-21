/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's pure parts: diagnostic ranges, the
 * Python, Pine and Rust outlines and the editor keys from the keymap
 * contract.
 */

import {Text} from '@codemirror/state';
import type {ScriptDiagnostic} from '@joseph/contracts';
import {DEFAULT_KEYMAP, contextBindings} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {
  comboToCodeMirrorKey,
  diagnosticRange,
  editorKeys,
  lineColumn,
  pineOutline,
  pythonOutline,
  rustOutline,
} from './model';

/** A three-line document. */
const DOC = Text.of(['import x', 'def f(a):', '    return a + bé']);

/**
 * Builds an error diagnostic.
 * @param fields Position fields.
 * @return The diagnostic.
 */
function diagnostic(fields: Partial<ScriptDiagnostic>): ScriptDiagnostic {
  return {severity: 'error', message: 'boom', line: 1, column: 1, ...fields};
}

/**
 * Returns the text a range covers.
 * @param range Offsets.
 * @param range.from Start offset.
 * @param range.to End offset.
 * @param doc Document, the three-line one by default.
 * @return The covered text.
 */
function covered(range: {from: number; to: number}, doc = DOC): string {
  return doc.sliceString(range.from, range.to);
}

describe('diagnosticRange', () => {
  it('marks the given range', () => {
    const range = diagnosticRange(
      DOC,
      diagnostic({line: 2, column: 5, end_line: 2, end_column: 6})
    );
    expect(covered(range)).toBe('f');
  });

  it('marks the word at a point, or the whole line', () => {
    expect(
      covered(diagnosticRange(DOC, diagnostic({line: 3, column: 12})))
    ).toBe('a');
    expect(
      covered(diagnosticRange(DOC, diagnostic({line: 3, column: 1})))
    ).toBe('    return a + bé');
    const pine = Text.of(['x = ta.smaa(close, 3)']);
    expect(
      covered(diagnosticRange(pine, diagnostic({line: 1, column: 5})), pine)
    ).toBe('ta.smaa');
  });

  it('counts columns in characters', () => {
    const range = diagnosticRange(
      DOC,
      diagnostic({line: 3, column: 17, end_line: 3, end_column: 18})
    );
    expect(covered(range)).toBe('é');
  });

  it('clamps positions past the document', () => {
    // Past the end of the last line no word starts: the line is marked.
    const past = diagnosticRange(DOC, diagnostic({line: 99, column: 99}));
    expect(covered(past)).toBe('    return a + bé');
    const end = diagnosticRange(
      DOC,
      diagnostic({line: 99, column: 99, end_line: 99, end_column: 99})
    );
    expect(covered(end)).toBe('é');
    const zero = diagnosticRange(DOC, diagnostic({line: 0, column: 0}));
    expect(zero.from).toBe(0);
    const backwards = diagnosticRange(
      DOC,
      diagnostic({line: 2, column: 5, end_line: 1, end_column: 1})
    );
    expect(covered(backwards)).toBe('f');
  });

  it('reads line and column of an offset', () => {
    expect(lineColumn(DOC, DOC.line(2).from + 4)).toEqual({line: 2, column: 5});
  });
});

describe('outlines', () => {
  it('lists Python classes and their methods', () => {
    const source =
      'from joseph_script import Indicator\n\n\nclass Mine(Indicator):\n' +
      '    def on_bar(self, ctx):\n        pass\n\n\ndef helper():\n    pass\n';
    expect(pythonOutline(source)).toEqual([
      {name: 'Mine', kind: 'class', line: 4, depth: 0},
      {name: 'on_bar', kind: 'function', line: 5, depth: 1},
      {name: 'helper', kind: 'function', line: 9, depth: 0},
    ]);
  });

  it('lists the Pine declaration, types, functions and variables', () => {
    const source = [
      '//@version=6',
      'indicator("Bands", overlay = true)',
      'type Pair',
      '    float a',
      'length = input.int(20, "Length")',
      'var float level = na',
      'double(x) =>',
      '    x * 2',
      'if close > open',
      '    level := close',
      'plot(double(close))',
    ].join('\n');
    expect(pineOutline(source)).toEqual([
      {name: 'indicator: Bands', kind: 'declaration', line: 2, depth: 0},
      {name: 'Pair', kind: 'type', line: 3, depth: 0},
      {name: 'length', kind: 'variable', line: 5, depth: 0},
      {name: 'level', kind: 'variable', line: 6, depth: 0},
      {name: 'double', kind: 'function', line: 7, depth: 0},
    ]);
  });

  it('lists the Rust items, impls, methods and constants', () => {
    const source = [
      'use joseph_script_sdk::Declaration;',
      '',
      '/// A momentum indicator.',
      '#[derive(Default)]',
      'pub struct Momentum;',
      '',
      'pub enum Side {',
      '    Long,',
      '    Short,',
      '}',
      '',
      'pub trait Helper {',
      '    fn help(&self) -> f64;',
      '}',
      '',
      'const LIMIT: usize = 500;',
      '',
      'impl Helper for Momentum {',
      '    fn help(&self) -> f64 {',
      '        1.0',
      '    }',
      '}',
      '',
      'impl Momentum {',
      '    pub fn new() -> Self {',
      '        Momentum',
      '    }',
      '}',
    ].join('\n');
    expect(rustOutline(source)).toEqual([
      {name: 'Momentum', kind: 'class', line: 5, depth: 0},
      {name: 'Side', kind: 'type', line: 7, depth: 0},
      {name: 'Helper', kind: 'type', line: 12, depth: 0},
      {name: 'help', kind: 'function', line: 13, depth: 1},
      {name: 'LIMIT', kind: 'variable', line: 16, depth: 0},
      {name: 'impl Momentum', kind: 'declaration', line: 18, depth: 0},
      {name: 'help', kind: 'function', line: 19, depth: 1},
      {name: 'impl Momentum', kind: 'declaration', line: 24, depth: 0},
      {name: 'new', kind: 'function', line: 25, depth: 1},
    ]);
  });

  it('reads a const function as a function, not a constant', () => {
    const source = 'pub const fn bound(value: f64) -> f64 {\n    value\n}\n';
    expect(rustOutline(source)).toEqual([
      {name: 'bound', kind: 'function', line: 1, depth: 0},
    ]);
  });
});

describe('editor keys', () => {
  it('converts combos to CodeMirror keys', () => {
    expect(comboToCodeMirrorKey('mod+enter')).toBe('Mod-Enter');
    expect(comboToCodeMirrorKey('mod+/')).toBe('Mod-/');
    expect(comboToCodeMirrorKey('shift+tab')).toBe('Shift-Tab');
    expect(comboToCodeMirrorKey('mod+s')).toBe('Mod-s');
    expect(comboToCodeMirrorKey('shift+alt+mod+arrowup')).toBe(
      'Shift-Alt-Mod-ArrowUp'
    );
    expect(comboToCodeMirrorKey('mod++')).toBe('Mod-+');
  });

  it('builds the editor text keys from the keymap contract', () => {
    const keys = editorKeys(contextBindings(DEFAULT_KEYMAP, 'editorText'));
    expect(keys).toEqual([
      {key: 'Tab', command: 'editor.indent'},
      {key: 'Shift-Tab', command: 'editor.outdent'},
      {key: 'Enter', command: 'editor.newline'},
      {key: 'Mod-/', command: 'editor.comment.toggle'},
      {key: 'Mod-Enter', command: 'editor.run'},
      {key: 'Mod-s', command: 'editor.save'},
      {key: 'Mod-w', command: 'editor.tab.close'},
      {key: 'Mod-b', command: 'editor.sidebar.toggle'},
    ]);
  });
});
