/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Turns a file or folder selection into the files of a script
 * import: the `.py` files of the scripts and the helper packages they
 * import, and `.pine` scripts and libraries, by path relative to the
 * chosen folder. Tooling, test and environment directories are left out;
 * the engine finds the scripts. Before sending, `planImport` previews what
 * each `.pine` file becomes with the Market service's own rules (its role
 * from its declaration, its script id from its file name or library
 * title), so libraries go first and collisions can be settled: files of a
 * selection that would save to one script id, and files that would add a
 * version to a script the user already has.
 */

import type {ScriptImport, ScriptVersion} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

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
 * @return False for files that are neither Python nor Pine, hidden or
 *     tooling directories and test or packaging files.
 */
export function importable(path: string, folder: boolean): boolean {
  const segments = path.split('/').filter(Boolean);
  const name = segments.at(-1) ?? '';
  if (!/\.(?:py|pine)$/.test(name) || name.startsWith('.')) return false;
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
 * @throws ImportSelectionError When no script files remain, or the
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
      skipped.push({
        path,
        reason: translate('path longer than {{count}} characters', 'shell', {
          count: MAX_PATH,
        }),
      });
    } else if (file.size > IMPORT_MAX_FILE_BYTES) {
      skipped.push({path, reason: translate('larger than 64 KiB')});
    } else {
      chosen.push({path, file});
    }
  }
  if (chosen.length === 0) {
    throw new ImportSelectionError(
      translate(
        'No Python (.py) or Pine (.pine) script files found in the selection.'
      )
    );
  }
  if (chosen.length > IMPORT_MAX_FILES) {
    throw new ImportSelectionError(
      translate(
        'The selection has {{count}} script files; one import takes at most {{max}}. Choose the folder of one package.',
        'shell',
        {count: chosen.length, max: IMPORT_MAX_FILES}
      )
    );
  }
  const total = chosen.reduce((sum, row) => sum + row.file.size, 0);
  if (total > IMPORT_MAX_TOTAL_BYTES) {
    throw new ImportSelectionError(
      translate(
        'The selected script files exceed 4 MB in total. Choose the folder of one package.'
      )
    );
  }
  chosen.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const [first, ...rest] = await Promise.all(
    chosen.map(async ({path, file}) => ({path, source: await file.text()}))
  );
  if (!first) throw new ImportSelectionError(translate('Nothing to import.'));
  return {files: [first, ...rest], skipped, ignored};
}

/** The first Pine declaration statement of a source (the server's rule). */
const PINE_DECLARATION = /^(indicator|strategy|library|study)\s*\(/m;

/** A Pine library's title (the server's rule). */
const PINE_TITLE = /^library\s*\(\s*(?:title\s*=\s*)?["']([^"']*)["']/m;

/**
 * Returns the script id the Market service gives a Pine file's name:
 * lower case, `_` and other separators as `-`, at most 63 characters,
 * starting with a letter.
 * @param text File stem or library title.
 * @return The id, or null when none results.
 */
export function pineSlug(text: string): string | null {
  const slug = text
    .toLowerCase()
    .replace(/_/g, '-')
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 63)
    .replace(/-+$/, '');
  return /^[a-z]/.test(slug) ? slug : null;
}

/** What one `.pine` file of an import becomes. */
export interface PineTarget {
  /** File path. */
  path: string;
  /** Joseph role from the declaration (`study()` is an indicator). */
  kind: 'indicator' | 'strategy' | 'library';
  /** Script id, or null when the name makes none. */
  scriptId: string | null;
  /** Why the server will refuse it, or null. */
  error: string | null;
}

/**
 * Previews what a `.pine` file becomes, as the Market service reads it.
 * @param path File path.
 * @param source File text.
 * @return Its role, script id and any error.
 */
export function pineTarget(path: string, source: string): PineTarget {
  const stem = (path.split('/').at(-1) ?? path).replace(/\.pine$/, '');
  const found = PINE_DECLARATION.exec(source);
  const statement = found?.[1] ?? 'indicator';
  const kind =
    statement === 'strategy' || statement === 'library'
      ? statement
      : 'indicator';
  const name =
    kind === 'library' ? (PINE_TITLE.exec(source)?.[1] ?? stem) : stem;
  const scriptId = pineSlug(name);
  let error: string | null = null;
  if (!found) {
    error = translate('no indicator(), strategy() or library() declaration');
  } else if (scriptId === null) {
    error = translate(
      "'{{name}}' makes no script id; rename the file or library",
      'shell',
      {name}
    );
  }
  return {path, kind, scriptId, error};
}

/** A file that would add a version to a script the user already has. */
export interface ImportCollision {
  /** File path. */
  path: string;
  /** The script id it saves to. */
  scriptId: string;
  /** The existing script's latest version. */
  existing: ScriptVersion;
}

/** An import after its collisions are found. */
export interface ImportPlan {
  /** Files to send: Pine libraries first, then the rest in path order. */
  files: Array<ScriptImport['files'][number]>;
  /** Files left out: an earlier file of the selection saves to their id. */
  duplicates: SkippedFile[];
  /** Files that would add a version to an existing script. */
  collisions: ImportCollision[];
}

/**
 * Orders an import and finds its collisions: Pine libraries go first (a
 * script may import them), a second `.pine` file with the script id of an
 * earlier one is left out, and a `.pine` file whose id names one of the
 * user's scripts is a collision to settle.
 * @param files Files read from the selection.
 * @param existing The user's scripts (latest versions).
 * @return The plan.
 */
export function planImport(
  files: ReadonlyArray<ScriptImport['files'][number]>,
  existing: readonly ScriptVersion[]
): ImportPlan {
  const targets = new Map<string, PineTarget>();
  for (const file of files) {
    if (file.path.endsWith('.pine')) {
      targets.set(file.path, pineTarget(file.path, file.source));
    }
  }
  const order = (path: string) =>
    targets.get(path)?.kind === 'library' ? 0 : targets.has(path) ? 1 : 2;
  const sorted = [...files].sort(
    (a, b) =>
      order(a.path) - order(b.path) ||
      (a.path < b.path ? -1 : a.path > b.path ? 1 : 0)
  );
  const seen = new Map<string, string>();
  const plan: ImportPlan = {files: [], duplicates: [], collisions: []};
  for (const file of sorted) {
    const id = targets.get(file.path)?.scriptId ?? null;
    const earlier = id === null ? undefined : seen.get(id);
    if (id !== null && earlier !== undefined) {
      plan.duplicates.push({
        path: file.path,
        reason: translate(
          'saves to script id {{id}}, as {{earlier}} does',
          'shell',
          {
            id,
            earlier,
          }
        ),
      });
      continue;
    }
    if (id !== null) {
      seen.set(id, file.path);
      const prior = existing.find(script => script.script_id === id);
      if (prior) {
        plan.collisions.push({path: file.path, scriptId: id, existing: prior});
      }
    }
    plan.files.push(file);
  }
  return plan;
}

/** Files an import sends, and the files it leaves out. */
export interface PreparedImport {
  /** Files to send, Pine libraries first; may be empty. */
  files: Array<ScriptImport['files'][number]>;
  /** Files left out, with the reason. */
  skipped: SkippedFile[];
}

/**
 * Settles a selection before it is sent: Python files are left out when
 * the service cannot take them, files for one script id after the first
 * are left out, and files that would add a version to an existing script
 * are sent only when `confirm` agrees.
 * @param selection Files read from the selection.
 * @param existing The user's scripts (latest versions).
 * @param pythonRefused Why Python files cannot be imported, or null when
 *     they can.
 * @param confirm Asked once with the collisions, if any; true sends them.
 * @return What to send and what was left out.
 */
export function prepareImport(
  selection: ImportSelection,
  existing: readonly ScriptVersion[],
  pythonRefused: string | null,
  confirm: (collisions: readonly ImportCollision[]) => boolean
): PreparedImport {
  const skipped: SkippedFile[] = [...selection.skipped];
  const files = selection.files.filter(file => {
    if (pythonRefused === null || !file.path.endsWith('.py')) return true;
    skipped.push({path: file.path, reason: pythonRefused});
    return false;
  });
  const plan = planImport(files, existing);
  skipped.push(...plan.duplicates);
  if (plan.collisions.length === 0 || confirm(plan.collisions)) {
    return {files: plan.files, skipped};
  }
  const kept = new Set(plan.collisions.map(item => item.path));
  for (const item of plan.collisions) {
    skipped.push({
      path: item.path,
      reason: translate('kept your script {{id}}', 'shell', {
        id: item.scriptId,
      }),
    });
  }
  return {files: plan.files.filter(file => !kept.has(file.path)), skipped};
}

/**
 * Returns why Python files of an import are left out when the isolated
 * Python runtime is off; Pine files need no runtime.
 * @param demo Whether the Terminal runs without a market engine.
 * @return The reason shown for each Python file.
 */
export function pythonImportRefusal(demo: boolean): string {
  return demo
    ? translate('Python scripts need the market engine')
    : translate(
        'Python scripts need the isolated runtime (JOSEPH_SCRIPT_RUNTIME=docker)'
      );
}

/**
 * Asks the user, with the browser's dialog, whether files may add new
 * versions to scripts they already have.
 * @param collisions Files that would add a version.
 * @return True to add the versions, false to keep the scripts.
 */
export function confirmCollisions(
  collisions: readonly ImportCollision[]
): boolean {
  const names = collisions
    .map(
      item =>
        `${item.path} → ${item.scriptId} (${item.existing.language ?? 'python'} ${item.existing.kind}, v${item.existing.version})`
    )
    .join('\n');
  return window.confirm(
    translate(
      'These files add a new version to scripts you already have:\n{{names}}\n\nOK adds the new versions; Cancel keeps your scripts and skips these files.',
      'shell',
      {names}
    )
  );
}
