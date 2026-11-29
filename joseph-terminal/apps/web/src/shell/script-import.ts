/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Turns a file or folder selection into the files of a script
 * import: the `.py` files of the scripts and the helper packages they
 * import, by path relative to the chosen folder. Tooling, test and
 * environment directories are left out; the engine finds the scripts.
 */

import type {ScriptImport} from '@joseph/contracts';

/** Most files one import accepts. */
export const IMPORT_MAX_FILES = 500;
/** Largest accepted file, in bytes. */
export const IMPORT_MAX_FILE_BYTES = 64 * 1024;
/** Largest accepted selection, in bytes. */
export const IMPORT_MAX_TOTAL_BYTES = 4 * 1024 * 1024;
/** Longest accepted relative path. */
const MAX_PATH = 512;
/** Directories that hold tooling, tests or installed environments. */
const IGNORED_DIRECTORIES = new Set([
  '__pycache__',
  'node_modules',
  'venv',
  'env',
  'site-packages',
  'build',
  'dist',
  'tests',
  'test',
]);

/** A selected file, as the browser's file inputs provide it. */
export type SelectedFile = Pick<
  File,
  'name' | 'size' | 'text' | 'webkitRelativePath'
>;

/** A file left out of the import, with the reason. */
export interface SkippedFile {
  /** Relative path. */
  path: string;
  /** Why it was left out. */
  reason: string;
}

/** Files to import and the files left out with a reason. */
export interface ImportSelection {
  /** Files to send, in path order; never empty. */
  files: ScriptImport['files'];
  /** Files left out with a reason the user should see. */
  skipped: SkippedFile[];
  /** Files not considered: other file types, tests and tool folders. */
  ignored: number;
}

/** A selection the import refuses as a whole. */
export class ImportSelectionError extends Error {
  /**
   * Creates the error.
   * @param message What the user should change.
   */
  constructor(message: string) {
    super(message);
    this.name = 'ImportSelectionError';
  }
}

/**
 * Returns the path a selected file is imported under.
 * @param file Selected file.
 * @return Its path relative to the chosen folder (the folder's own name
 *     first), or its name when files were selected one by one.
 */
export function importPath(
  file: Pick<SelectedFile, 'name' | 'webkitRelativePath'>
): string {
  return (file.webkitRelativePath || file.name).replace(/\\/g, '/');
}

/**
 * Tells whether a path is a script or helper module worth sending.
 * @param path Relative path; with a folder selection its first segment is
 *     the chosen folder, which is never ignored.
 * @param folder Whether the path comes from a folder selection.
 * @return False for non-Python files, hidden or tooling directories and
 *     test or packaging files.
 */
export function importable(path: string, folder: boolean): boolean {
  const segments = path.split('/').filter(Boolean);
  const name = segments.at(-1) ?? '';
  if (!name.endsWith('.py') || name.startsWith('.')) return false;
  if (
    name.startsWith('test_') ||
    name.endsWith('_test.py') ||
    name === 'conftest.py' ||
    name === 'setup.py'
  ) {
    return false;
  }
  return segments
    .slice(folder ? 1 : 0, -1)
    .every(dir => !dir.startsWith('.') && !IGNORED_DIRECTORIES.has(dir));
}

/**
 * Reads a file or folder selection into the files of one import.
 * @param selection Files from a file or folder input.
 * @return Files to send with the files left out.
 * @throws ImportSelectionError When no Python files remain, or the
 *     selection is over the file-count or total-size limit.
 */
export async function readImportSelection(
  selection: Iterable<SelectedFile> | ArrayLike<SelectedFile>
): Promise<ImportSelection> {
  const chosen: Array<{path: string; file: SelectedFile}> = [];
  const skipped: SkippedFile[] = [];
  let ignored = 0;
  for (const file of Array.from(selection)) {
    const path = importPath(file);
    if (!importable(path, Boolean(file.webkitRelativePath))) {
      ignored += 1;
    } else if (path.length > MAX_PATH) {
      skipped.push({path, reason: `path longer than ${MAX_PATH} characters`});
    } else if (file.size > IMPORT_MAX_FILE_BYTES) {
      skipped.push({path, reason: 'larger than 64 KiB'});
    } else {
      chosen.push({path, file});
    }
  }
  if (chosen.length === 0) {
    throw new ImportSelectionError(
      'No Python script files found in the selection.'
    );
  }
  if (chosen.length > IMPORT_MAX_FILES) {
    throw new ImportSelectionError(
      `The selection has ${chosen.length} Python files; one import takes at most ${IMPORT_MAX_FILES}. Choose the folder of one package.`
    );
  }
  const total = chosen.reduce((sum, row) => sum + row.file.size, 0);
  if (total > IMPORT_MAX_TOTAL_BYTES) {
    throw new ImportSelectionError(
      'The selected Python files exceed 4 MB in total. Choose the folder of one package.'
    );
  }
  chosen.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const [first, ...rest] = await Promise.all(
    chosen.map(async ({path, file}) => ({path, source: await file.text()}))
  );
  if (!first) throw new ImportSelectionError('Nothing to import.');
  return {files: [first, ...rest], skipped, ignored};
}
