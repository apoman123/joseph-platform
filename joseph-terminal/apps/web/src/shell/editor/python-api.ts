/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Completion of the Python `joseph_script` API in the script
 * editor: the role base classes and declarations of the `joseph_script`
 * module, the class attributes a script may declare, and the members of
 * the `ctx` context every entry point receives. The lists mirror
 * `joseph-market-engine/src/joseph_script/__init__.py` and the `Context`
 * class of `joseph/scripts/worker.py`; a unit test checks them against
 * those files.
 */

import type {
  Completion,
  CompletionContext,
  CompletionResult,
} from '@codemirror/autocomplete';
import {syntaxTree} from '@codemirror/language';

/** One documented name of the API. */
export interface ApiName {
  /** Name as typed. */
  name: string;
  /** Completion kind. */
  kind: 'class' | 'method' | 'property' | 'constant' | 'function';
  /** Call signature or type, shown next to the name. */
  detail: string;
  /** One-line description. */
  info: string;
}

/** Public names of the `joseph_script` module. */
export const MODULE_NAMES: readonly ApiName[] = [
  {
    name: 'Indicator',
    kind: 'class',
    detail: 'base class',
    info: 'Plots values; implement on_bar(self, ctx).',
  },
  {
    name: 'Strategy',
    kind: 'class',
    detail: 'base class',
    info: 'Simulates orders on closed bars; implement on_bar(self, ctx).',
  },
  {
    name: 'Library',
    kind: 'class',
    detail: 'base class',
    info: 'Shares code with pinned importers; implement exports(self).',
  },
  {
    name: 'Filter',
    kind: 'class',
    detail: 'base class',
    info: 'Screens instruments; implement matches(self, ctx) -> bool.',
  },
  {
    name: 'Alert',
    kind: 'class',
    detail: 'base class',
    info: 'Reports conditions on closed bars; implement on_bar(self, ctx).',
  },
  {
    name: 'Script',
    kind: 'class',
    detail: 'declarations',
    info: 'Optional declarations shared by every role.',
  },
  {
    name: 'Input',
    kind: 'class',
    detail:
      'Input(default, title="", minimum=None, maximum=None, options=None, step=None, group="", tooltip="")',
    info: 'A declared, user-configurable input.',
  },
  {
    name: 'Request',
    kind: 'class',
    detail:
      'Request(tf, instrument_id=None, limit=500, intrabars=False, tf_input="", unless="", unless_input="")',
    info: 'A declared other symbol or resolution read with ctx.request.',
  },
  {
    name: 'Unavailable',
    kind: 'class',
    detail: 'exception',
    info: 'Raise when required data is missing; scans report it.',
  },
  {
    name: 'role_of',
    kind: 'function',
    detail: 'role_of(cls)',
    info: 'Returns the role name of a script class, or None.',
  },
  {
    name: 'declarations',
    kind: 'function',
    detail: 'declarations(cls)',
    info: 'Returns the class declarations as JSON.',
  },
];

/** Class attributes a script class may declare: name, type, description. */
const ATTRIBUTE_ROWS: ReadonlyArray<readonly [string, string, string]> = [
  ['ID', 'str', 'Stable catalog slug of built-in and plugin scripts.'],
  ['TITLE', 'str', 'Display name; the class name when empty.'],
  ['SHORT_TITLE', 'str', 'Compact legend name; TITLE when empty.'],
  ['DESCRIPTION', 'str', 'One or two plain-text sentences.'],
  ['OVERLAY', 'bool', 'Whether plots share the price pane.'],
  ['INPUTS', 'dict[str, Input]', 'Declared inputs in display order.'],
  ['REQUESTS', 'dict[str, Request]', 'Other series read with ctx.request.'],
  ['CATEGORY', 'str', 'Optional catalog section.'],
  ['PERIODS', 'tuple[str, ...]', 'Calendar periods read with ctx.period.'],
  ['INCREMENTAL', 'bool', 'Indicator opts into sandbox checkpoints.'],
  ['METRICS', 'tuple[str, ...]', 'Filter data loaded beyond the snapshot.'],
  [
    'PROPERTIES',
    'dict[str, Any]',
    'Strategy properties, by Pine strategy() name.',
  ],
  [
    'ALERT_MESSAGE',
    'str | None',
    "Default order-fill alert template; TradingView's default when None.",
  ],
];

/** Class attributes a script class may declare. */
export const CLASS_ATTRIBUTES: readonly ApiName[] = ATTRIBUTE_ROWS.map(
  ([name, detail, info]) => ({name, kind: 'constant', detail, info})
);

/** Properties and attributes of the context: name, type, description. */
const CONTEXT_PROPERTIES: ReadonlyArray<readonly [string, string, string]> = [
  ['bar', 'dict', 'The current visible OHLCV bar.'],
  ['equity', 'float', 'Strategy equity marked at the close.'],
  ['bar_index', 'int', 'Zero-based index of the current bar.'],
  ['is_first', 'bool', 'Whether this is the first bar.'],
  ['is_last', 'bool', 'Whether this is the last available bar.'],
  ['is_confirmed', 'bool', 'Whether the bar is closed and confirmed.'],
  ['kind', 'str', 'Script role of this run.'],
  ['total_bars', 'int', 'Number of bars in this run.'],
  ['inputs', 'dict', 'Input values of this run.'],
  ['state', 'dict', 'Per-run state that survives from bar to bar.'],
  ['position_size', 'float', 'Signed position on the broker emulator.'],
  [
    'strategy',
    'StrategyOrders',
    'Pine-style order API: entry, order, exit, close, close_all, cancel, risk.',
  ],
  ['pending', 'list[dict]', 'Orders waiting to fill.'],
  [
    'fills',
    'list[dict]',
    'Fills so far: time, side, quantity, price, fee, effect.',
  ],
  ['cash', 'float', 'Equity minus the position marked at the close.'],
  ['instrument_id', 'str', 'Canonical instrument id.'],
  ['timeframe', 'str', 'Chart resolution, such as "15m".'],
  ['snapshot', 'dict', 'Quote snapshot of a filter run.'],
  ['instrument', 'dict', 'Instrument metadata.'],
  ['overlay', 'bool', 'Whether plots share the price pane.'],
];

/** Methods of the context: signature and description. */
const CONTEXT_METHODS: ReadonlyArray<readonly [string, string]> = [
  [
    'request(alias, field="close", *, intrabars=False)',
    'Reads a declared other timeframe or symbol.',
  ],
  ['intrabars(alias)', 'Lower-timeframe bars inside the current bar.'],
  ['closed_bar(alias)', 'Latest declared-series bar closed by now.'],
  ['period(tf)', 'Bounds of the calendar period of the current bar.'],
  [
    'input(name, default=None, *, minimum=None, maximum=None, options=None)',
    'Reads and bounds a user-configurable input.',
  ],
  ['series(field="close")', 'One OHLCV field through the current bar.'],
  ['optional_series(field)', 'An optional provider field through now.'],
  ['sma(field="close", length=20)', 'Simple moving average of closed bars.'],
  [
    'plot(name, value, *, color="#5cb8e6", style="line", width=2, offset=0, display="all")',
    'Plots a named value on the current bar.',
  ],
  [
    'alert(message, *, name="alert", severity="INFO")',
    'Records a preview condition.',
  ],
  ['visual(kind, *, id=None, **data)', 'Creates or replaces a raw visual.'],
  ['delete(id)', 'Removes a script-owned visual.'],
  [
    'line(from_ms, from_price, to_ms, to_price, *, id=None, color="#5cb8e6", width=1, style="solid", extend="none")',
    'Draws a segment, ray or extended line.',
  ],
  [
    'polyline(points, *, id=None, color="#5cb8e6", closed=False, fill=None)',
    'Draws connected time/price points.',
  ],
  [
    'box(from_ms, to_ms, lower, upper, *, id=None, color="#5cb8e6", opacity=0.15, text="")',
    'Draws a price/time zone.',
  ],
  [
    'label(text, *, time_ms=None, price=None, id=None, color="#e4edf1", position="at")',
    'Places a text annotation.',
  ],
  [
    'table(name, rows, *, position="top_right", color="#e4edf1", background="#122431")',
    'Shows a fixed-position table.',
  ],
  [
    'hline(name, price, *, color="#8fa5b3", style="dashed")',
    'Draws a named horizontal level.',
  ],
  [
    'fill(first, second, *, color="#5cb8e6", opacity=0.15, id=None)',
    'Shades between two plots or levels.',
  ],
  [
    'linefill(first, second, *, color="#5cb8e6", opacity=0.15)',
    'Fills between two script-owned lines.',
  ],
  ['bgcolor(color, *, opacity=0.15)', "Colors the current bar's background."],
  ['barcolor(color)', "Overrides the current candle's color."],
  [
    'plotshape(shape="circle", *, text="", position="below", color="#5cb8e6", id=None)',
    'Marks the current candle.',
  ],
  [
    'plotchar(character, *, color="#5cb8e6", position="below")',
    'Places a character on the current bar.',
  ],
  ['plotarrow(value, *, color="#5cb8e6")', 'Marks up or down values.'],
  [
    'plotcandle(name, open, high, low, close, *, color="#5cb8e6", bars=False)',
    'Plots synthetic candles or OHLC bars.',
  ],
  [
    'plotbar(name, open_value, high, low, close, *, color="#5cb8e6")',
    'Plots a named OHLC bar.',
  ],
  [
    'alertcondition(condition, title, message, *, severity="INFO")',
    'Publishes a confirmed-bar condition.',
  ],
  [
    'entry(side, quantity=1.0, *, stop=None, target=None, comment="")',
    "Queues a simulated order for the next bar's open.",
  ],
  ['close(comment="")', 'Closes the simulated position on the next open.'],
  [
    'cancel()',
    'Cancels the original-API entries still waiting; whether one was.',
  ],
];

/** Members of the context passed to on_bar and matches. */
export const CONTEXT_MEMBERS: readonly ApiName[] = [
  ...CONTEXT_PROPERTIES.map(([name, detail, info]): ApiName => ({
    name,
    kind: 'property',
    detail,
    info,
  })),
  ...CONTEXT_METHODS.map(([signature, info]): ApiName => ({
    name: signature.slice(0, signature.indexOf('(')),
    kind: 'method',
    detail: signature,
    info,
  })),
];

/**
 * Turns API names into completion options.
 * @param names Names to offer.
 * @return Options with their signature and description.
 */
function options(names: readonly ApiName[]): Completion[] {
  return names.map(item => ({
    label: item.name,
    type: item.kind,
    detail: item.detail,
    info: item.info,
  }));
}

/** Prebuilt option lists. */
const MODULE_OPTIONS = options(MODULE_NAMES);
const CONTEXT_OPTIONS = options(CONTEXT_MEMBERS);
const TOP_OPTIONS = [...MODULE_OPTIONS, ...options(CLASS_ATTRIBUTES)];
/** Syntax nodes inside which completion stays quiet. */
const QUIET_NODES = new Set(['Comment', 'String', 'FormatString']);

/**
 * Completes the `joseph_script` API: `ctx.` members, `joseph_script.`
 * names, and the base classes and class attributes elsewhere. Names
 * declared in the file come from the Python language's own source. Quiet
 * in comments and strings.
 * @param context Completion request.
 * @return Options from the start of the word, or null.
 */
export function josephScriptCompletions(
  context: CompletionContext
): CompletionResult | null {
  for (
    let node: ReturnType<ReturnType<typeof syntaxTree>['resolveInner']> | null =
      syntaxTree(context.state).resolveInner(context.pos, -1);
    node;
    node = node.parent
  ) {
    if (QUIET_NODES.has(node.name)) return null;
  }
  const member = context.matchBefore(/[A-Za-z_]\w*\.\w*$/);
  if (member) {
    const dot = member.text.indexOf('.');
    const owner = member.text.slice(0, dot);
    const from = member.from + dot + 1;
    if (owner === 'ctx' || owner === 'context') {
      return {from, options: CONTEXT_OPTIONS, validFor: /^\w*$/};
    }
    if (owner === 'joseph_script') {
      return {from, options: MODULE_OPTIONS, validFor: /^\w*$/};
    }
    return null;
  }
  const word = context.matchBefore(/[A-Za-z_]\w*$/);
  if (!word && !context.explicit) return null;
  return {
    from: word ? word.from : context.pos,
    options: TOP_OPTIONS,
    validFor: /^\w*$/,
  };
}
