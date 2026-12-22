/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pine authoring in the script editor: the templates a new
 * Pine script starts from (generic, built-in-style content), the save
 * payload of a Pine tab, the debounced check that validates the source as
 * it is typed and turns the answer into diagnostics, and the summary the
 * status bar shows.
 */

import {
  ApiError,
  type InputSpec,
  type PineDeclaration,
  type ScriptDiagnostic,
  type ScriptInput,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, useRef} from 'react';
import type {OwnedScriptsClient} from './owned-scripts';

/** Roles a Pine script can be saved as. */
export type PineKind =
  'indicator' | 'strategy' | 'library' | 'filter' | 'alert';

/** A generic Pine Script v6 indicator a new Pine indicator starts with. */
export const PINE_TEMPLATE = `//@version=6
indicator("My Pine indicator", overlay = true)
length = input.int(20, "Length", minval = 1)
average = ta.sma(close, length)
plot(average, "Average", color = color.blue)
`;

/** Templates of each role: generic studies in the built-ins' style. */
const PINE_TEMPLATES: Readonly<Record<PineKind, string>> = {
  indicator: PINE_TEMPLATE,
  strategy: `//@version=6
strategy("My Pine strategy", overlay = true)
fastLength = input.int(10, "Fast length", minval = 1)
slowLength = input.int(30, "Slow length", minval = 1)
fast = ta.sma(close, fastLength)
slow = ta.sma(close, slowLength)
if ta.crossover(fast, slow)
    strategy.entry("Long", strategy.long)
if ta.crossunder(fast, slow)
    strategy.close("Long")
plot(fast, "Fast", color = color.blue)
plot(slow, "Slow", color = color.orange)
`,
  library: `//@version=6
//@description Helpers other Pine scripts import.
library("MyLibrary")

//@function Returns the midpoint of two values.
//@param a First value.
//@param b Second value.
//@returns Their mean.
export midpoint(float a, float b) =>
    (a + b) / 2
`,
  filter: `//@version=6
indicator("My Pine filter")
length = input.int(20, "Length", minval = 1)
// A filter matches a symbol when its first plot is neither na nor zero on
// the last bar.
plot(close > ta.sma(close, length) ? 1 : 0, "Above average")
`,
  alert: `//@version=6
indicator("My Pine alert", overlay = true)
length = input.int(20, "Length", minval = 1)
average = ta.sma(close, length)
plot(average, "Average", color = color.blue)
alertcondition(ta.crossover(close, average), "Cross above", "{{ticker}} closed above its average")
`,
};

/**
 * Returns the template of a new Pine script.
 * @param kind Script role.
 * @return Pine source.
 */
export function pineTemplate(kind: PineKind): string {
  return PINE_TEMPLATES[kind];
}

/** What the editor needs to save or check a Pine tab. */
export interface PineDraftFields {
  /** Script id. */
  slug: string;
  /** Role. */
  kind: PineKind;
  /** Name (the declaration's title replaces it on save). */
  name: string;
  /** Source. */
  source: string;
  /** Default input values. */
  defaults: Record<string, unknown>;
  /** Library pins by import path. */
  libraries: ScriptInput['libraries'];
  /** Version the save follows, or null for a new script. */
  expectedVersion: number | null;
}

/**
 * Builds the save or validate payload of a Pine tab: `language: 'pine'`,
 * no Python-only fields; the server reads the name, overlay and inputs
 * from the declarations.
 * @param fields Tab fields.
 * @return The payload.
 */
export function pineDraft(fields: PineDraftFields): ScriptInput {
  return {
    script_id: fields.slug,
    kind: fields.kind,
    name: fields.name.trim() || 'Pine script',
    source: fields.source,
    language: 'pine',
    defaults: fields.defaults,
    libraries: fields.libraries,
    ...(fields.expectedVersion !== null
      ? {expected_version: fields.expectedVersion}
      : {}),
  };
}

/** The outcome of checking a Pine source. */
export interface PineCheckResult {
  /** `ok` (no errors), `errors`, or `unavailable` (no answer). */
  state: 'ok' | 'errors' | 'unavailable';
  /** Errors and warnings with codes, at lines of the source. */
  diagnostics: ScriptDiagnostic[];
  /** The declaration, when the source compiled. */
  declaration: PineDeclaration | null;
  /** Typed inputs, when the source compiled. */
  inputs: Record<string, InputSpec>;
  /** Why no answer came, for `unavailable`. */
  message: string | null;
}

/**
 * Validates a Pine payload and turns the answer into a check result: a
 * valid script's warnings, or an invalid one's diagnostics (a 422 body);
 * any other failure leaves the source unchecked.
 * @param client Owned-script client.
 * @param draft Payload.
 * @return The result; never rejects.
 */
export async function checkPineSource(
  client: Pick<OwnedScriptsClient, 'validate'>,
  draft: ScriptInput
): Promise<PineCheckResult> {
  try {
    const validation = await client.validate(draft);
    const inputs: Record<string, InputSpec> = {};
    for (const [id, spec] of Object.entries(validation.inputs ?? {})) {
      if (spec) inputs[id] = spec;
    }
    return {
      state: 'ok',
      diagnostics: [...(validation.diagnostics ?? [])],
      declaration: validation.declaration ?? null,
      inputs,
      message: null,
    };
  } catch (error) {
    if (error instanceof ApiError && error.body.diagnostics?.length) {
      return {
        state: 'errors',
        diagnostics: [...error.body.diagnostics],
        declaration: null,
        inputs: {},
        message: null,
      };
    }
    return {
      state: 'unavailable',
      diagnostics: [],
      declaration: null,
      inputs: {},
      message: error instanceof Error ? error.message : String(error),
    };
  }
}

/** Delay after the last keystroke before the source is checked. */
export const CHECK_DELAY_MS = 450;

/**
 * Checks a Pine draft as it is typed: once the text has been still for
 * `CHECK_DELAY_MS`, and only the latest answer is kept.
 * @param client Owned-script client.
 * @param draft Payload to check, or null when there is nothing to check.
 * @param onResult Receives each result with the key it was checked for.
 * @param key What the draft belongs to (the tab), passed back with the
 *     result.
 */
export function usePineCheck(
  client: Pick<OwnedScriptsClient, 'validate'>,
  draft: ScriptInput | null,
  onResult: (key: string, result: PineCheckResult) => void,
  key: string
): void {
  const latest = useRef(onResult);
  latest.current = onResult;
  const sequence = useRef(0);
  const text = draft ? JSON.stringify(draft) : null;
  useEffect(() => {
    if (text === null) return;
    const ticket = ++sequence.current;
    const timer = setTimeout(() => {
      // The payload is the JSON just built from a ScriptInput.
      const body = JSON.parse(text) as ScriptInput;
      void checkPineSource(client, body).then(result => {
        if (ticket === sequence.current) latest.current(key, result);
      });
    }, CHECK_DELAY_MS);
    return () => void clearTimeout(timer);
  }, [client, key, text]);
}

/**
 * Summarizes diagnostics for the status bar.
 * @param diagnostics Diagnostics of the source.
 * @return Such as `No problems` or `2 errors, 1 warning`.
 */
export function problemSummary(
  diagnostics: readonly ScriptDiagnostic[]
): string {
  const errors = diagnostics.filter(item => item.severity === 'error').length;
  const warnings = diagnostics.length - errors;
  if (diagnostics.length === 0) return translate('No problems', 'shell');
  const parts: string[] = [];
  if (errors) {
    parts.push(
      translate(
        errors === 1 ? '{{count}} error' : '{{count}} errors',
        'shell',
        {count: errors}
      )
    );
  }
  if (warnings) {
    parts.push(
      translate(
        warnings === 1 ? '{{count}} warning' : '{{count}} warnings',
        'shell',
        {count: warnings}
      )
    );
  }
  return parts.join(', ');
}
