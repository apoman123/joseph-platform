/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview How the settings dialog maps declared inputs to controls,
 * lays them out and checks the values typed into them. Catalog inputs
 * carry a default and bounds; a script's inputs (Pine's `input.*` and a
 * Python input's typed kind) also carry their
 * `type` (`int`, `float`, `bool`, `string`, `color`, `source`, `symbol`,
 * `timeframe`, `session`, `time`, `price`, `text_area`, `enum`), an
 * `inline` row, a tooltip and `confirm`:
 *
 * - numbers get a number field that steps by the input's `step` within
 *   its bounds, an `options` list a choice list;
 * - a colour (`#RRGGBB` or `#RRGGBBAA`) gets a colour picker and an
 *   opacity field;
 * - `time` a date and time field (UTC), `session` a text field checked
 *   against `HHMM-HHMM[:days]`, `text_area` a text area, `source`,
 *   `enum` and `timeframe` choice lists (a timeframe without options
 *   offers the common intervals, the chart's own first), `symbol` a text
 *   field;
 * - fields of one group that share an `inline` id share a row.
 */

import type {CatalogInput, InputSpec} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/** A declared input as the dialog reads it. */
export interface FieldSpec extends CatalogInput {
  /** Typed input control, or undefined when inferred from `default`. */
  type?: InputSpec['type'];
  /** Row id shared by inputs on one row, or null. */
  inline?: string | null;
  /** Whether the input must be confirmed when the study is added. */
  confirm?: boolean;
}

/** One editable input. */
export interface StudyField {
  /** Input name. */
  name: string;
  /** Declared input, or a generic one for owned scripts. */
  spec: FieldSpec;
}

/** The control an input gets. */
export type InputControl =
  | 'bool'
  | 'choice'
  | 'color'
  | 'number'
  | 'text'
  | 'textarea'
  | 'time'
  | 'session'
  | 'symbol'
  | 'timeframe';

/** Colours the colour inputs accept: `#RRGGBB` or `#RRGGBBAA`. */
const COLOR = /^#[0-9a-fA-F]{6}(?:[0-9a-fA-F]{2})?$/;

/** A session: `HHMM-HHMM`, optional `:days` (1-7), comma-separated. */
const SESSION =
  /^(?:[0-2]\d[0-5]\d-[0-2]\d[0-5]\d(?::[1-7]+)?)(?:,[0-2]\d[0-5]\d-[0-2]\d[0-5]\d(?::[1-7]+)?)*$/;

/** Pine intervals a timeframe input without options offers. */
export const TIMEFRAME_CHOICES: readonly string[] = [
  '',
  '1',
  '5',
  '15',
  '30',
  '60',
  '240',
  '1D',
  '1W',
  '1M',
];

/**
 * Picks the control of an input.
 * @param spec Declared input.
 * @return The control.
 */
export function inputControl(spec: FieldSpec): InputControl {
  switch (spec.type) {
    case 'bool':
      return 'bool';
    case 'color':
      return 'color';
    case 'time':
      return 'time';
    case 'session':
      return spec.options ? 'choice' : 'session';
    case 'text_area':
      return 'textarea';
    case 'symbol':
      return 'symbol';
    case 'timeframe':
      return spec.options ? 'choice' : 'timeframe';
    case 'source':
    case 'enum':
      return 'choice';
    case 'int':
    case 'float':
    case 'price':
      return spec.options ? 'choice' : 'number';
    case 'string':
      return spec.options ? 'choice' : 'text';
    default:
      break;
  }
  if (typeof spec.default === 'boolean') return 'bool';
  if (spec.options) return 'choice';
  if (typeof spec.default === 'string' && COLOR.test(spec.default)) {
    return 'color';
  }
  return typeof spec.default === 'number' ? 'number' : 'text';
}

/**
 * Lays the fields of one group out in rows: consecutive fields that share
 * an `inline` id share a row, every other field has its own.
 * @param fields Fields of one group, in declaration order.
 * @return Rows of fields.
 */
export function inputRows(fields: readonly StudyField[]): StudyField[][] {
  const rows: StudyField[][] = [];
  for (const field of fields) {
    const inline = field.spec.inline ?? null;
    const last = rows.at(-1);
    const previous = last?.at(-1)?.spec.inline ?? null;
    if (last && inline !== null && inline === previous) last.push(field);
    else rows.push([field]);
  }
  return rows;
}

/**
 * Groups fields by their `group`, in order of first appearance; fields
 * without one are in `Inputs`.
 * @param fields Fields in declaration order.
 * @return Groups with their fields.
 */
export function inputGroups(
  fields: readonly StudyField[]
): Map<string, StudyField[]> {
  const groups = new Map<string, StudyField[]>();
  for (const field of fields) {
    const group = field.spec.group || 'Inputs';
    groups.set(group, [...(groups.get(group) ?? []), field]);
  }
  return groups;
}

/**
 * Splits a colour into its `#rrggbb` part and its opacity.
 * @param value Colour such as `#FF5252FF`, or anything else.
 * @param fallback Colour when the value is not one.
 * @return The `#rrggbb` part (lower case) and opacity 0-100.
 */
export function splitColor(
  value: unknown,
  fallback = '#5cb8e6'
): {rgb: string; opacity: number} {
  if (typeof value !== 'string' || !COLOR.test(value)) {
    return {rgb: fallback, opacity: 100};
  }
  const alpha = value.length === 9 ? parseInt(value.slice(7), 16) : 255;
  return {
    rgb: value.slice(0, 7).toLowerCase(),
    opacity: Math.round((alpha / 255) * 100),
  };
}

/**
 * Joins a colour and an opacity in the declared colour's form.
 * @param rgb `#rrggbb` colour.
 * @param opacity Opacity 0-100.
 * @param withAlpha Whether the declared colour has an alpha part (Pine
 *     colours are `#RRGGBBAA`).
 * @return The colour, `#RRGGBBAA` (upper case) with alpha, else `#rrggbb`.
 */
export function joinColor(
  rgb: string,
  opacity: number,
  withAlpha: boolean
): string {
  if (!withAlpha) return rgb;
  const alpha = Math.round((Math.min(100, Math.max(0, opacity)) / 100) * 255);
  return `${rgb}${alpha.toString(16).padStart(2, '0')}`.toUpperCase();
}

/**
 * Formats epoch milliseconds for a `datetime-local` field, in UTC.
 * @param ms Epoch milliseconds.
 * @return Such as `2026-01-02T09:30`, or '' for a non-number.
 */
export function timeText(ms: unknown): string {
  if (typeof ms !== 'number' || !Number.isFinite(ms)) return '';
  return new Date(ms).toISOString().slice(0, 16);
}

/**
 * Reads a `datetime-local` value as UTC epoch milliseconds.
 * @param text Such as `2026-01-02T09:30`.
 * @return Epoch milliseconds, or NaN when it is not a date.
 */
export function timeValue(text: string): number {
  return /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(text)
    ? Date.parse(`${text.slice(0, 16)}:00Z`)
    : Number.NaN;
}

/**
 * Checks and converts one edited value against its declaration.
 * @param spec Declared input.
 * @param raw Edited value.
 * @return The value to store, or the error to show.
 */
export function checkValue(
  spec: FieldSpec,
  raw: unknown
): {ok: true; value: unknown} | {ok: false; error: string} {
  const control = inputControl(spec);
  if (control === 'number') {
    const number = Number(raw);
    if (String(raw ?? '').trim() === '' || !Number.isFinite(number)) {
      return {ok: false, error: translate('Enter a number', 'shell')};
    }
    if (spec.minimum !== null && number < spec.minimum) {
      return {
        ok: false,
        error: translate('At least {{value}}', 'shell', {
          value: spec.minimum,
        }),
      };
    }
    if (spec.maximum !== null && number > spec.maximum) {
      return {
        ok: false,
        error: translate('At most {{value}}', 'shell', {
          value: spec.maximum,
        }),
      };
    }
    const integer =
      spec.type === 'int' ||
      (spec.type === undefined &&
        Number.isInteger(spec.default) &&
        spec.step === 1);
    if (integer && spec.type === 'int' && !Number.isInteger(number)) {
      return {
        ok: false,
        error: translate('Enter a whole number', 'shell'),
      };
    }
    return {ok: true, value: integer ? Math.round(number) : number};
  }
  if (control === 'color') {
    return COLOR.test(String(raw))
      ? {ok: true, value: raw}
      : {ok: false, error: translate('Use a #rrggbb color', 'shell')};
  }
  if (control === 'time') {
    return typeof raw === 'number' && Number.isFinite(raw)
      ? {ok: true, value: raw}
      : {ok: false, error: translate('Pick a date and time', 'shell')};
  }
  if (control === 'session') {
    return SESSION.test(String(raw ?? ''))
      ? {ok: true, value: raw}
      : {
          ok: false,
          error: translate('Use HHMM-HHMM, such as 0930-1600', 'shell'),
        };
  }
  if (control === 'symbol' && String(raw ?? '').trim() === '') {
    return {ok: false, error: translate('Enter a symbol', 'shell')};
  }
  return {ok: true, value: raw};
}

/**
 * Validates edited values against their declarations.
 * @param fields Form fields.
 * @param values Edited values.
 * @return Inputs that differ from the defaults, or per-field errors.
 */
export function collectInputs(
  fields: readonly StudyField[],
  values: Readonly<Record<string, unknown>>
):
  | {ok: true; inputs: Record<string, unknown>}
  | {ok: false; errors: Record<string, string>} {
  const inputs: Record<string, unknown> = {};
  const errors: Record<string, string> = {};
  for (const {name, spec} of fields) {
    const checked = checkValue(spec, values[name]);
    if (!checked.ok) {
      errors[name] = checked.error;
      continue;
    }
    if (checked.value !== spec.default) inputs[name] = checked.value;
  }
  return Object.keys(errors).length ? {ok: false, errors} : {ok: true, inputs};
}

/**
 * Completes the declared inputs of an owned script version into the
 * dialog's form: catalog fields plus a Pine input's type, row and
 * confirmation.
 * @param inputs Declared inputs of the version, or undefined.
 * @return Inputs in declaration order, or null when the version declares
 *     none (its stored inputs are edited instead).
 */
export function declaredInputs(
  inputs: Readonly<Record<string, InputSpec | undefined>> | undefined
): Record<string, FieldSpec> | null {
  if (!inputs || Object.keys(inputs).length === 0) return null;
  const out: Record<string, FieldSpec> = {};
  for (const [name, spec] of Object.entries(inputs)) {
    if (!spec) continue;
    out[name] = {
      default: spec.default,
      title: spec.title ?? '',
      minimum: spec.minimum ?? null,
      maximum: spec.maximum ?? null,
      options: spec.options ?? null,
      step: spec.step ?? null,
      group: spec.group ?? '',
      tooltip: spec.tooltip ?? '',
      ...(spec.type ? {type: spec.type} : {}),
      ...(spec.inline ? {inline: spec.inline} : {}),
      ...(spec.confirm ? {confirm: true} : {}),
    };
  }
  return out;
}
