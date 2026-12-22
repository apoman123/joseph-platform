/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's document model: the supported roles,
 * the templates a new script starts from, the tab shape, the dirty check
 * against the saved version, and the fields a declared version carries
 * into its next version.
 */

import type {
  ScriptConsole,
  ScriptDiagnostic,
  ScriptImportResult,
  ScriptInput,
  ScriptVersion,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {pineTemplate, type PineCheckResult} from './pine-authoring';
import type {ScriptLanguage} from './editor/code-editor';
import type {SkippedFile} from './script-import';

/** Supported independent source roles in editor order. */
export const PYTHON_KINDS = [
  'indicator',
  'strategy',
  'library',
  'filter',
  'alert',
] as const;
/** Independent script role. */
export type Kind = (typeof PYTHON_KINDS)[number];
/** Roles a Rust script can be saved as; the engine has no library role. */
export type RustKind = Exclude<Kind, 'library'>;

/**
 * Returns the default inputs stored with a new template, so the chart's
 * settings dialog can edit the inputs the template reads.
 * @param kind Indicator, strategy, library, filter or alert role.
 * @return Pretty-printed JSON object of input defaults.
 */
export function templateDefaults(kind: Kind): string {
  const defaults: Record<Kind, Record<string, number>> = {
    indicator: {length: 20},
    strategy: {},
    library: {},
    filter: {minimum_price: 10},
    alert: {threshold: 200},
  };
  return JSON.stringify(defaults[kind], null, 2);
}

/**
 * Creates a concrete, executable example inheriting the role's own abstract base.
 * @param kind Indicator, strategy, library, filter or alert role.
 * @return Python source with one concrete class and the required override.
 */
export function pythonTemplate(kind: Kind): string {
  const base = kind.charAt(0).toUpperCase() + kind.slice(1);
  const implementations = {
    indicator:
      '    def on_bar(self, ctx):\n        """Plots a configurable average using closed source bars."""\n        length = ctx.input("length", 20, minimum=1, maximum=500)\n        ctx.plot("Average", ctx.sma(length=int(length)))\n',
    strategy:
      '    def on_bar(self, ctx):\n        """Simulates next-bar-open fills; never places live orders."""\n        fast = ctx.sma(length=10)\n        slow = ctx.sma(length=30)\n        if fast is not None and slow is not None:\n            ctx.plot("Fast", fast)\n            ctx.plot("Slow", slow, color="#e66fd2")\n            if fast > slow and ctx.position_size == 0:\n                ctx.entry("long", quantity=1)\n            elif fast < slow and ctx.position_size > 0:\n                ctx.close()\n',
    library:
      '    def exports(self):\n        """Exports reusable objects to explicitly pinned importers."""\n        def mean(values):\n            """Returns the mean of a nonempty numeric sequence."""\n            return sum(values) / len(values)\n        return {"mean": mean}\n',
    filter:
      '    def matches(self, ctx):\n        """Selects actual market quotes above the configured threshold."""\n        price = ctx.snapshot.get("last")\n        minimum = ctx.input("minimum_price", 10, minimum=0)\n        return price is not None and float(price) >= minimum\n',
    alert:
      '    def on_bar(self, ctx):\n        """Reports a condition; live jobs deliver only future closed bars."""\n        threshold = ctx.input("threshold", 200, minimum=0)\n        if ctx.bar["close"] > threshold:\n            ctx.alert("Price closed above threshold", name="above-threshold")\n',
  };
  return `from joseph_script import ${base}\n\n\nclass My${base}(${base}):\n    """User-owned ${kind} implementation."""\n\n${implementations[kind]}`;
}

/** Templates of each role a Rust script can be saved as. */
const RUST_TEMPLATES: Readonly<Record<RustKind, string>> = {
  indicator: `use joseph_script_sdk::{Context, Declaration, Indicator, Input, Script, ScriptError, export_script};

/// Plots the close minus the close \`length\` bars ago.
#[derive(Default)]
pub struct MyIndicator;

impl Script for MyIndicator {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("My Indicator")
            .input("length", Input::new(20).title("Length").minimum(1.0).maximum(500.0))
    }
}

impl Indicator for MyIndicator {
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let length = ctx.inputs().length("length")?;
        let history = ctx.history();
        let value = (history.len() > length)
            .then(|| history[history.len() - 1].close - history[history.len() - 1 - length].close);
        ctx.plot("My Indicator", value)
    }
}

export_script!(indicator: MyIndicator);
`,
  strategy: `use joseph_script_sdk::{Declaration, Entry, Input, PriceSource, Script, ScriptError, Strategy, StrategyContext, export_script};

/// Simulates next-bar-open fills; never places live orders.
#[derive(Default)]
pub struct MyStrategy;

impl Script for MyStrategy {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("My Strategy")
            .input("fast", Input::new(10).title("Fast length").minimum(1.0).maximum(500.0))
            .input("slow", Input::new(30).title("Slow length").minimum(2.0).maximum(2000.0))
    }
}

impl Strategy for MyStrategy {
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let fast = ctx.sma(PriceSource::Close, ctx.inputs().length("fast")?)?;
        let slow = ctx.sma(PriceSource::Close, ctx.inputs().length("slow")?)?;
        let (Some(fast), Some(slow)) = (fast, slow) else {
            return Ok(());
        };
        ctx.plot("Fast", fast)?;
        ctx.plot("Slow", slow)?;
        if fast > slow && ctx.position_size() <= 0.0 {
            ctx.entry_with(Entry::long(1.0).comment("fast above slow"))?;
        } else if fast < slow && ctx.position_size() > 0.0 {
            ctx.close("fast below slow")?;
        }
        Ok(())
    }
}

export_script!(strategy: MyStrategy);
`,
  filter: `use joseph_script_sdk::{Context, Decision, Declaration, Filter, Input, Script, ScriptError, export_script};

/// Selects actual market quotes above the configured threshold.
#[derive(Default)]
pub struct MyFilter;

impl Script for MyFilter {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("My Filter")
            .input("minimum_price", Input::new(10.0).title("Minimum price").minimum(0.0))
    }
}

impl Filter for MyFilter {
    fn matches(&mut self, ctx: &Context) -> Result<Decision, ScriptError> {
        let minimum = ctx.inputs().f64("minimum_price")?;
        match ctx.snapshot_number("last") {
            Some(price) => Ok(Decision::from(price >= minimum)),
            None => Ok(Decision::unavailable("no snapshot yet")),
        }
    }
}

export_script!(filter: MyFilter);
`,
  alert: `use joseph_script_sdk::{Alert, Context, Declaration, Input, Script, ScriptError, Severity, export_script};

/// Reports a condition; live jobs deliver only future closed bars.
#[derive(Default)]
pub struct MyAlert;

impl Script for MyAlert {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("My Alert")
            .input("threshold", Input::new(200).title("Threshold").minimum(0.0))
    }
}

impl Alert for MyAlert {
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let threshold = ctx.inputs().f64("threshold")?;
        if ctx.bar().close > threshold {
            ctx.alert("Price closed above threshold", "above-threshold", Severity::Info)?;
        }
        Ok(())
    }
}

export_script!(alert: MyAlert);
`,
};

/**
 * Returns the template of a new Rust script.
 * @param kind Script role; never library, the engine has no Rust library role.
 * @return Rust source.
 */
export function rustTemplate(kind: RustKind): string {
  return RUST_TEMPLATES[kind];
}

/** What the editor needs to save a Rust tab. */
export interface RustDraftFields {
  /** Script id. */
  slug: string;
  /** Role. */
  kind: Kind;
  /** Name (the module declaration's title replaces it on save). */
  name: string;
  /** Source. */
  source: string;
  /** Default input values the author set. */
  defaults: Record<string, unknown>;
  /** Version the save follows, or null for a new script. */
  expectedVersion: number | null;
}

/**
 * Builds the save or validate payload of a Rust tab: `language: 'rust'`,
 * no Python- or Pine-only fields; the engine reads the name, overlay and
 * inputs from the module declaration on every save and keeps the defaults
 * the author set for declared inputs.
 * @param fields Tab fields.
 * @return The payload.
 */
export function rustDraft(fields: RustDraftFields): ScriptInput {
  return {
    script_id: fields.slug,
    kind: fields.kind,
    name: fields.name.trim() || 'Rust script',
    source: fields.source,
    language: 'rust',
    defaults: fields.defaults,
    ...(fields.expectedVersion !== null
      ? {expected_version: fields.expectedVersion}
      : {}),
  };
}

/**
 * Parses a JSON object while refusing arrays, null and primitive values.
 * @param value Editor JSON text.
 * @return Object suitable for strict server validation.
 * @throws Error If parsing fails or the root is not an object.
 */
export function object(value: string): Record<string, unknown> {
  const parsed: unknown = JSON.parse(value);
  if (!parsed || Array.isArray(parsed) || typeof parsed !== 'object') {
    throw new Error(translate('Expected a JSON object.'));
  }
  return parsed as Record<string, unknown>;
}

/**
 * Returns the fields a declared (imported) version carries into its next
 * version: the declaration flag, its module and helper modules, and the
 * settings the engine read from the class declarations. The engine reads
 * the declarations again on save, so these only keep the version whole.
 * @param version Loaded declared version.
 * @return Fields to merge into the save payload; absent ones stay
 *     undefined and are not serialized.
 */
export function declaredFields(version: ScriptVersion): Partial<ScriptInput> {
  return {
    declared: true,
    module: version.module,
    modules: version.modules,
    inputs: version.inputs,
    short_title: version.short_title,
    description: version.description,
    category: version.category,
    periods: version.periods,
    metrics: version.metrics,
  };
}

/** What the last import from the editor did. */
export interface ImportOutcome {
  /** One outcome per script file. */
  scripts: ScriptImportResult['scripts'];
  /** Files left out, with the reason. */
  skipped: SkippedFile[];
}

/** One open document of the editor. */
export interface ScriptTab {
  /** Tab identity, stable while the tab is open. */
  id: string;
  /** Source language. */
  language: ScriptLanguage;
  /** Script role. */
  kind: Kind;
  /** Script slug. */
  slug: string;
  /** Display name. */
  name: string;
  /** Source text. */
  source: string;
  /** Default inputs as JSON text. */
  defaults: string;
  /** Pinned libraries as JSON text. */
  libraries: string;
  /** Other timeframes and symbols as JSON text. */
  requests: string;
  /** Whether plots share the price pane. */
  overlay: boolean;
  /** Saved version this tab edits, or null for a new script. */
  saved: ScriptVersion | null;
  /** Version number in the version picker. */
  selectedVersion: number;
  /** Problems the engine reported for this source. */
  diagnostics: ScriptDiagnostic[];
  /** Output of the last run, or null. */
  console: ScriptConsole | null;
  /**
   * State of the as-you-type check of a Pine source: `idle` before the
   * first answer, `ok`, `errors`, or `unavailable` without an answer.
   */
  check: PineCheckResult['state'] | 'idle';
}

/**
 * Returns whether a tab differs from its saved version.
 * @param tab Editor tab.
 * @return True for new scripts, edited sources or settings, and settings
 *     that are not valid JSON.
 */
export function isDirty(tab: ScriptTab): boolean {
  const saved = tab.saved;
  if (!saved) return true;
  try {
    if (tab.language === 'pine') {
      // A Pine script's name and overlay come from its declaration.
      return (
        tab.source !== saved.source ||
        tab.slug !== saved.script_id ||
        JSON.stringify(object(tab.libraries)) !==
          JSON.stringify(saved.libraries ?? {})
      );
    }
    if (tab.language === 'rust') {
      // A Rust script's name and overlay come from its module declaration;
      // the defaults keep the values the author set.
      return (
        tab.source !== saved.source ||
        tab.slug !== saved.script_id ||
        JSON.stringify(object(tab.defaults)) !==
          JSON.stringify(saved.defaults ?? {})
      );
    }
    return (
      tab.source !== saved.source ||
      tab.slug !== saved.script_id ||
      tab.name !== saved.name ||
      tab.overlay !== saved.overlay ||
      JSON.stringify(object(tab.defaults)) !==
        JSON.stringify(saved.defaults ?? {}) ||
      JSON.stringify(object(tab.libraries)) !==
        JSON.stringify(saved.libraries ?? {}) ||
      JSON.stringify(object(tab.requests)) !==
        JSON.stringify(saved.requests ?? {})
    );
  } catch {
    // Settings that do not parse cannot match the saved version.
    return true;
  }
}

/**
 * Creates a tab for a new script of a role.
 * @param id Tab identity.
 * @param kind Script role.
 * @param language Python, Pine or Rust.
 * @return The tab, with the role's template.
 */
export function newTab(
  id: string,
  kind: Kind,
  language: ScriptLanguage
): ScriptTab {
  const pine = language === 'pine';
  const rust = language === 'rust';
  return {
    id,
    language,
    kind,
    slug: pine ? `my-pine-${kind}` : rust ? `my-rust-${kind}` : `my-${kind}`,
    name: pine ? `My Pine ${kind}` : rust ? `My Rust ${kind}` : `My ${kind}`,
    source: pine
      ? pineTemplate(kind)
      : rust
        ? // The engine has no Rust library role; the toolbar offers none.
          rustTemplate(kind === 'library' ? 'indicator' : kind)
        : pythonTemplate(kind),
    defaults: pine ? '{}' : templateDefaults(kind),
    libraries: '{}',
    requests: '{}',
    overlay: true,
    saved: null,
    selectedVersion: 1,
    diagnostics: [],
    console: null,
    check: 'idle',
  };
}

/**
 * Creates the tab contents of a saved version.
 * @param id Tab identity.
 * @param version Saved immutable version.
 * @return The tab, clean against that version.
 */
export function versionTab(id: string, version: ScriptVersion): ScriptTab {
  return {
    id,
    language:
      version.language === 'pine'
        ? 'pine'
        : version.language === 'rust'
          ? 'rust'
          : 'python',
    kind: version.kind,
    slug: version.script_id,
    name: version.name,
    source: version.source,
    defaults: JSON.stringify(version.defaults ?? {}, null, 2),
    libraries: JSON.stringify(version.libraries ?? {}, null, 2),
    requests: JSON.stringify(version.requests ?? {}, null, 2),
    overlay: version.overlay ?? true,
    saved: version,
    selectedVersion: version.version,
    diagnostics: [],
    console: null,
    check: 'idle',
  };
}
