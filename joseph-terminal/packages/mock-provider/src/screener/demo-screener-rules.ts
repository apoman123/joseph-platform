/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO screener rules: the limits and screenerRefusal messages of the
 * market engine's `joseph/screening/models.py` (`check_screen`,
 * `check_setup`), in the same order, so DEMO refuses a screen or a setup
 * as the engine does.
 */

import {
  ApiError,
  type ErrorCode,
  type ScreenColumn,
  type ScreenFilter,
  type ScreenInput,
  type ScreenUniverse,
  type ScreenerSetupInput,
} from '@joseph/contracts';
import {FIXED_COLUMNS} from './demo-measure';

/** Most value columns of one screen. */
export const MAX_COLUMNS = 15;
/** Most filters of one screen. */
export const MAX_FILTERS = 20;
/** Most bars a crossed filter looks back. */
export const MAX_WITHIN = 20;
/** Most instruments one screen evaluates. */
export const MAX_SYMBOLS = 10_000;
/** Fewest bars a value column reads. */
export const MIN_HISTORY = 50;
/** Most bars a value column reads. */
export const MAX_HISTORY = 1000;
/** Longest setup name, column title, plot or alertcondition name. */
export const MAX_NAME = 64;
/** Most saved setups of one user. */
export const MAX_SETUPS = 50;
/** Most hidden columns a setup view lists. */
export const MAX_HIDDEN = 25;

/** Filter operators that look for a cross. */
export const CROSSES: ReadonlySet<string> = new Set([
  'crossed_above',
  'crossed_below',
]);
/** Filter operators that compare with `value` and `value2`. */
export const RANGES: ReadonlySet<string> = new Set(['between', 'outside']);

/** Value column id pattern. */
const COLUMN_ID = /^[a-z][a-z0-9_]{0,31}$/;
/** Script reference pattern. */
const SCRIPT_REF =
  /^(?:[a-z][a-z0-9-]{0,62}|builtin:[a-z][a-z0-9_-]{0,63}|plugin:[a-z0-9_.-]{1,64}:[a-z][a-z0-9_-]{0,63})$/;

/**
 * Builds an `ApiError` with a contract error body.
 * @param status HTTP status.
 * @param code Contract error code.
 * @param message Message, worded as the market engine words it.
 * @return Error to throw.
 */
export function screenerRefusal(
  status: number,
  code: ErrorCode,
  message: string
): ApiError {
  return new ApiError(status, {
    code,
    message,
    trace_id: 'demo',
    retryable: false,
    field_errors: [],
  });
}

/**
 * Builds a 422 screenerRefusal.
 * @param message Message.
 * @return Error to throw.
 */
function invalid(message: string): ApiError {
  return screenerRefusal(422, 'VALIDATION_FAILED', message);
}

/**
 * Counts code points, as the services count characters.
 * @param text Text.
 * @return Length.
 */
function size(text: string): number {
  return [...text].length;
}

/**
 * Checks that a universe names what its kind needs.
 * @param universe Universe.
 * @throws ApiError 422 when a field is missing or belongs to another kind.
 */
function checkUniverse(universe: ScreenUniverse): void {
  const query = universe.query ?? '';
  if (universe.kind === 'watchlist') {
    if (universe.watchlist_id == null) {
      throw invalid('a watchlist universe needs watchlist_id');
    }
    if (
      universe.preset_id != null ||
      universe.venue != null ||
      universe.market_type != null ||
      query
    ) {
      throw invalid('a watchlist universe takes only watchlist_id');
    }
  } else if (universe.kind === 'preset') {
    if (universe.preset_id == null) {
      throw invalid('a preset universe needs preset_id');
    }
    if (
      universe.watchlist_id != null ||
      universe.venue != null ||
      universe.market_type != null ||
      query
    ) {
      throw invalid('a preset universe takes only preset_id');
    }
  } else {
    if (universe.venue == null) throw invalid('a venue universe needs venue');
    if (universe.watchlist_id != null || universe.preset_id != null) {
      throw invalid('a venue universe takes venue, market_type and query');
    }
    if (size(query) > 120) {
      throw invalid('query must have at most 120 characters');
    }
  }
}

/**
 * Checks a plot or alertcondition name.
 * @param value Name or null.
 * @param field Field path.
 * @throws ApiError 422 when it is empty or too long.
 */
function checkName(value: string | null | undefined, field: string): void {
  if (value != null && (size(value) < 1 || size(value) > MAX_NAME)) {
    throw invalid(`${field} must have 1 to ${MAX_NAME} characters`);
  }
}

/**
 * Checks the value columns.
 * @param columns Columns.
 * @throws ApiError 422 on the first broken rule.
 */
function checkColumns(columns: readonly ScreenColumn[]): void {
  if (columns.length > MAX_COLUMNS) {
    throw invalid(`a screen has at most ${MAX_COLUMNS} value columns`);
  }
  const seen = new Set<string>();
  columns.forEach((column, index) => {
    const where = `columns[${index}]`;
    if (!COLUMN_ID.test(column.column_id)) {
      throw invalid(
        `${where}.column_id must be 1 to 32 lowercase letters, digits or _, starting with a letter`
      );
    }
    if ((FIXED_COLUMNS as readonly string[]).includes(column.column_id)) {
      throw invalid(`${where}.column_id ${column.column_id} is a fixed column`);
    }
    if (seen.has(column.column_id)) {
      throw invalid(`column id ${column.column_id} is used twice`);
    }
    seen.add(column.column_id);
    if (!SCRIPT_REF.test(column.script_id)) {
      throw invalid(`${where}.script_id is not a script id`);
    }
    if (column.version != null && column.version < 1) {
      throw invalid(`${where}.version must be at least 1`);
    }
    if (column.plot != null && column.alertcondition != null) {
      throw invalid(`${where} reads a plot or an alertcondition, not both`);
    }
    checkName(column.plot, `${where}.plot`);
    checkName(column.alertcondition, `${where}.alertcondition`);
    if (size(column.title ?? '') > MAX_NAME) {
      throw invalid(`${where}.title must have at most ${MAX_NAME} characters`);
    }
  });
}

/**
 * Checks the filters against the known columns.
 * @param filters Filters.
 * @param known Fixed and value column ids.
 * @throws ApiError 422 on the first broken rule.
 */
function checkFilters(
  filters: readonly ScreenFilter[],
  known: ReadonlySet<string>
): void {
  if (filters.length > MAX_FILTERS) {
    throw invalid(`a screen has at most ${MAX_FILTERS} filters`);
  }
  filters.forEach((rule, index) => {
    const where = `filters[${index}]`;
    const value = rule.value ?? null;
    const value2 = rule.value2 ?? null;
    const against = rule.against ?? null;
    const within = rule.within ?? 1;
    if (!known.has(rule.column)) {
      throw invalid(`${where} reads an unknown column ${rule.column}`);
    }
    if (RANGES.has(rule.op)) {
      if (against !== null) {
        throw invalid(`${where} ${rule.op} compares with values, not a column`);
      }
      if (value === null || value2 === null) {
        throw invalid(`${where} ${rule.op} needs value and value2`);
      }
      if (value > value2) {
        throw invalid(`${where} value must not exceed value2`);
      }
    } else {
      if (value2 !== null) {
        throw invalid(`${where} value2 belongs to between and outside`);
      }
      if (value === null && against === null) {
        throw invalid(`${where} needs a value or another column`);
      }
      if (value !== null && against !== null) {
        throw invalid(`${where} compares with a value or a column, not both`);
      }
      if (against !== null && !known.has(against)) {
        throw invalid(`${where} compares with an unknown column ${against}`);
      }
    }
    if (within < 1 || within > MAX_WITHIN) {
      throw invalid(`${where}.within must be between 1 and ${MAX_WITHIN}`);
    }
    if (within > 1 && !CROSSES.has(rule.op)) {
      throw invalid(`${where}.within applies to crossed filters only`);
    }
  });
}

/**
 * Returns the fixed and value column ids of a screen.
 * @param screen Screen.
 * @return Known column ids.
 */
export function knownColumns(screen: ScreenInput): Set<string> {
  return new Set<string>([
    ...FIXED_COLUMNS,
    ...(screen.columns ?? []).map(column => column.column_id),
  ]);
}

/**
 * Applies a screen's limits, in the order the engine checks them.
 * @param screen Screen.
 * @throws ApiError 422 on the first broken rule.
 */
export function checkScreen(screen: ScreenInput): void {
  checkUniverse(screen.universe);
  const maxSymbols = screen.max_symbols ?? 500;
  if (maxSymbols < 1 || maxSymbols > MAX_SYMBOLS) {
    throw invalid(`max_symbols must be between 1 and ${MAX_SYMBOLS}`);
  }
  const history = screen.history_bars ?? 300;
  if (history < MIN_HISTORY || history > MAX_HISTORY) {
    throw invalid(
      `history_bars must be between ${MIN_HISTORY} and ${MAX_HISTORY}`
    );
  }
  checkColumns(screen.columns ?? []);
  checkFilters(screen.filters ?? [], knownColumns(screen));
}

/**
 * Applies a setup's limits: its name, its screen, then its view.
 * @param input Setup.
 * @return The stripped name.
 * @throws ApiError 422 on the first broken rule.
 */
export function checkSetup(input: ScreenerSetupInput): string {
  const name = input.name.trim();
  if (size(name) < 1 || size(name) > MAX_NAME) {
    throw invalid(`name must have 1 to ${MAX_NAME} characters`);
  }
  checkScreen(input.screen);
  const view = input.view ?? {};
  const hidden = view.hidden ?? [];
  if (hidden.length > MAX_HIDDEN) {
    throw invalid(`view.hidden lists at most ${MAX_HIDDEN} columns`);
  }
  const known = knownColumns(input.screen);
  for (const column of [...hidden, view.sort_column ?? null]) {
    if (column !== null && !known.has(column)) {
      throw invalid(`view names an unknown column ${column}`);
    }
  }
  return name;
}
