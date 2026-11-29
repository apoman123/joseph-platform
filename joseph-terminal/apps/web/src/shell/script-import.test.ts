/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Selection rules of the script import. */

import {describe, expect, it} from 'vitest';
import {
  IMPORT_MAX_FILE_BYTES,
  ImportSelectionError,
  importPath,
  importable,
  readImportSelection,
  type SelectedFile,
} from './script-import';

/**
 * Builds a selected file.
 * @param path Relative path; the folder-selection path when it has a slash.
 * @param source File text.
 * @param size Reported size, the text length by default.
 * @return File as a file input provides it.
 */
function selected(path: string, source = '', size?: number): SelectedFile {
  const folder = path.includes('/');
  return {
    name: path.split('/').at(-1) ?? path,
    webkitRelativePath: folder ? path : '',
    size: size ?? source.length,
    text: async () => source,
  };
}

describe('script import selection', () => {
  it('keeps package paths and leaves out tooling, tests and other files', async () => {
    const result = await readImportSelection([
      selected('repo/src/pkg/band.py', 'class Band: ...'),
      selected('repo/src/pkg/__init__.py'),
      selected('repo/src/pkg/util/__init__.py'),
      selected('repo/README.md'),
      selected('repo/setup.py'),
      selected('repo/src/pkg/test_band.py'),
      selected('repo/src/pkg/band_test.py'),
      selected('repo/conftest.py'),
      selected('repo/tests/helpers.py'),
      selected('repo/.venv/lib/x.py'),
      selected('repo/venv/lib/x.py'),
      selected('repo/src/pkg/__pycache__/band.py'),
      selected('repo/node_modules/x.py'),
      selected('repo/build/lib/pkg/band.py'),
      selected('repo/.git/hooks/x.py'),
    ]);
    expect(result.files).toEqual([
      {path: 'repo/src/pkg/__init__.py', source: ''},
      {path: 'repo/src/pkg/band.py', source: 'class Band: ...'},
      {path: 'repo/src/pkg/util/__init__.py', source: ''},
    ]);
    expect(result.skipped).toEqual([]);
    expect(result.ignored).toBe(12);
  });

  it('uses file names for single files and never ignores the chosen folder', () => {
    expect(importPath({name: 'band.py', webkitRelativePath: ''})).toBe(
      'band.py'
    );
    expect(importable('band.py', false)).toBe(true);
    expect(importable('test/band.py', true)).toBe(true);
    expect(importable('repo/test/band.py', true)).toBe(false);
  });

  it('reports files over 64 KiB and refuses empty or oversized selections', async () => {
    const result = await readImportSelection([
      selected('big.py', '', IMPORT_MAX_FILE_BYTES + 1),
      selected('small.py', 'x = 1'),
    ]);
    expect(result.files.map(file => file.path)).toEqual(['small.py']);
    expect(result.skipped).toEqual([
      {path: 'big.py', reason: 'larger than 64 KiB'},
    ]);
    await expect(readImportSelection([selected('notes.txt')])).rejects.toThrow(
      'No Python script files'
    );
    const many = Array.from({length: 501}, (_, index) =>
      selected(`m${index}.py`)
    );
    await expect(readImportSelection(many)).rejects.toThrow('at most 500');
    const heavy = Array.from({length: 70}, (_, index) =>
      selected(`h${index}.py`, '', 60 * 1024)
    );
    await expect(readImportSelection(heavy)).rejects.toBeInstanceOf(
      ImportSelectionError
    );
  });
});
