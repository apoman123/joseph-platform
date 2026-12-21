/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart settings (contract `ChartSettings`): factory defaults,
 * resolution of stored values, patches, per-theme colours and the user's
 * own defaults for new charts.
 *
 * Every stored field is optional, so a chart without settings, or with
 * settings from an older build, resolves to the factory defaults field by
 * field. Values that fail their contract rule (a wrong type, an unknown
 * enum value, a colour that is not `#rrggbb[aa]`) are dropped when settings
 * are read, never rejected, so one bad field cannot lose a workspace.
 * Colours are kept per theme (`colors.dark`, `colors.light`): a colour set
 * while one theme is shown leaves the other theme's colours alone.
 */

import type {ChartColors, ChartSettings} from '@joseph/contracts';

/** Key-value storage (structurally the same as `WorkspaceStorage`). */
export interface ChartDefaultsStorage {
  /**
   * Reads a stored string.
   * @param key Storage key.
   * @return Stored text, or null when the key is absent.
   */
  getItem(key: string): string | null;
  /**
   * Stores a string, replacing any previous value.
   * @param key Storage key.
   * @param value Text to store.
   */
  setItem(key: string, value: string): void;
}

/** Colour theme of the Terminal. */
export type ChartThemeName = 'dark' | 'light';

/** Colour keys a user can set (contract `ChartColors`). */
export type ChartColorKey = keyof ChartColors;

/** Every colour key, in dialog order. */
export const CHART_COLOR_KEYS: readonly ChartColorKey[] = [
  'up',
  'down',
  'border_up',
  'border_down',
  'wick_up',
  'wick_down',
  'line',
  'background',
  'background_bottom',
  'grid_vert',
  'grid_horz',
  'crosshair',
  'scale_text',
  'scale_lines',
  'watermark',
];

/** Section of the settings. */
type Section<K extends keyof ChartSettings> = NonNullable<ChartSettings[K]>;

/** Price-scale labels with every value present. */
export type ScaleLabels = Required<NonNullable<Section<'scales'>['labels']>>;

/** Trading options: the known toggles plus feature-owned keys. */
export type TradingSettings = {positions: boolean; orders: boolean} & Record<
  string,
  boolean | string | number
>;

/** Settings with every non-colour field resolved. */
export interface ResolvedChartSettings {
  /** Symbol tab. */
  symbol: Required<Omit<Section<'symbol'>, 'precision'>> & {
    precision: number | null;
  };
  /** Status line. */
  status_line: Required<Section<'status_line'>>;
  /** Price scale. */
  scales: Required<Omit<Section<'scales'>, 'labels'>> & {labels: ScaleLabels};
  /** Grid, crosshair, watermark and scale text. */
  lines: Required<Section<'lines'>>;
  /** Background and margins. */
  canvas: Required<Section<'canvas'>>;
  /** Trading overlays. */
  trading: TradingSettings;
  /** Event marks. */
  events: Required<Section<'events'>>;
  /** Renko display: the brick size, null when automatic. */
  renko: Required<Section<'renko'>>;
  /** Baseline style: the level as a percent of the pane's height. */
  baseline: Required<Section<'baseline'>>;
  /** Kagi display: the reversal threshold, null when automatic. */
  kagi: Required<Section<'kagi'>>;
  /** Line Break display: the number of recent lines a reversal breaks. */
  line_break: Required<Section<'line_break'>>;
  /** Point & Figure display: the box size, null when automatic. */
  point_figure: Required<Section<'point_figure'>>;
}

/** Factory defaults (TradingView's defaults where Joseph has the feature). */
export const DEFAULT_CHART_SETTINGS: Readonly<ResolvedChartSettings> =
  Object.freeze({
    symbol: {
      body_visible: true,
      borders_visible: false,
      wicks_visible: true,
      color_on_previous_close: false,
      line_width: 2,
      precision: null,
      time_zone: 'exchange',
    },
    status_line: {
      title: true,
      ohlc: true,
      change: true,
      volume: true,
      indicator_titles: true,
      indicator_inputs: true,
      indicator_values: true,
    },
    scales: {
      auto: true,
      invert: false,
      lock_ratio: false,
      price_only: false,
      placement: 'right',
      merge_compare: false,
      labels: {
        symbol_last: true,
        symbol_last_line: true,
        previous_close: false,
        high_low: false,
        bid_ask: false,
        countdown: true,
        indicator_values: true,
      },
    },
    lines: {
      grid_vert: true,
      grid_horz: true,
      crosshair_style: 'dashed',
      watermark: false,
      text_size: 11,
    },
    canvas: {
      background: 'solid',
      margin_top: 10,
      margin_bottom: 8,
      margin_right: 6,
    },
    trading: {positions: true, orders: true},
    events: {executions: true},
    renko: {brick_size: null},
    // The baseline level, the line-break count and the P&F reversal keep
    // OpenTern's defaults; the kagi reversal and the P&F box size derive
    // one from the ATR of the last 14 bars until set (null).
    baseline: {level_percent: 50},
    kagi: {reversal: null},
    line_break: {lines: 3},
    point_figure: {box_size: null, reversal: 3},
  } satisfies ResolvedChartSettings);

/** Colour rule of the contract. */
const COLOR = /^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/;

/** Time zone rule of the contract. */
const TIME_ZONE = /^(exchange|local|UTC|[A-Za-z_]+(\/[A-Za-z0-9_+-]+){1,2})$/;

/**
 * Largest box size the contract accepts (Renko brick, Kagi reversal or
 * Point & Figure box), in price units.
 */
const MAX_BOX_SIZE = 1_000_000_000;

/**
 * Integer limits of the numeric fields, by `section.field`.
 */
const INTEGER_LIMITS: Readonly<Record<string, readonly [number, number]>> = {
  'symbol.line_width': [1, 4],
  'symbol.precision': [0, 10],
  'lines.text_size': [9, 16],
  'canvas.margin_top': [0, 40],
  'canvas.margin_bottom': [0, 40],
  'canvas.margin_right': [0, 100],
  'line_break.lines': [1, 100],
  'point_figure.reversal': [1, 100],
};

/** Allowed values of the enum fields, by `section.field`. */
const ENUMS: Readonly<Record<string, readonly string[]>> = {
  'scales.placement': ['right', 'left'],
  'lines.crosshair_style': ['solid', 'dashed', 'dotted'],
  'canvas.background': ['solid', 'gradient'],
};

/**
 * Returns whether a value is a plain object.
 * @param value Candidate.
 * @return True for non-null, non-array objects.
 */
function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

/**
 * Checks one field against the shape of its default.
 * @param path `section.field`, for the integer and enum rules.
 * @param value Stored value.
 * @param fallback Default value, whose type the value must have.
 * @return Whether the value may be kept.
 */
function validField(path: string, value: unknown, fallback: unknown): boolean {
  if (path === 'symbol.precision') {
    if (value === null) return true;
  }
  if (path === 'symbol.time_zone') {
    return typeof value === 'string' && TIME_ZONE.test(value);
  }
  if (
    path === 'renko.brick_size' ||
    path === 'kagi.reversal' ||
    path === 'point_figure.box_size'
  ) {
    // null is the automatic size (Renko derives one from recent movement,
    // Kagi and Point & Figure from the ATR of the last 14 bars); a fixed
    // size is a finite positive number within the contract maximum.
    if (value === null) return true;
    return (
      typeof value === 'number' &&
      Number.isFinite(value) &&
      value > 0 &&
      value <= MAX_BOX_SIZE
    );
  }
  if (path === 'baseline.level_percent') {
    // A level is a finite share of the pane's height, in percent.
    return (
      typeof value === 'number' &&
      Number.isFinite(value) &&
      value >= 0 &&
      value <= 100
    );
  }
  const limits = INTEGER_LIMITS[path];
  if (limits) {
    return (
      typeof value === 'number' &&
      Number.isInteger(value) &&
      value >= limits[0] &&
      value <= limits[1]
    );
  }
  const allowed = ENUMS[path];
  if (allowed) return typeof value === 'string' && allowed.includes(value);
  return typeof value === typeof fallback;
}

/**
 * Keeps the valid colours of one theme.
 * @param value Stored colours.
 * @return Valid colours, or undefined when none are valid.
 */
function cleanColors(value: unknown): ChartColors | undefined {
  if (!isRecord(value)) return undefined;
  const out: Record<string, string> = {};
  for (const key of CHART_COLOR_KEYS) {
    const color = value[key];
    if (typeof color === 'string' && COLOR.test(color)) out[key] = color;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

/**
 * Drops every value of untrusted settings that breaks the contract and
 * every empty section, keeping the rest as stored.
 * @param value Stored settings (any JSON).
 * @return Clean settings, or undefined when nothing valid is left.
 */
export function sanitizeChartSettings(
  value: unknown
): ChartSettings | undefined {
  if (!isRecord(value)) return undefined;
  const out: Record<string, unknown> = {};
  const defaults = DEFAULT_CHART_SETTINGS as unknown as Record<
    string,
    Record<string, unknown>
  >;
  for (const section of [
    'symbol',
    'status_line',
    'scales',
    'lines',
    'canvas',
    'events',
    'renko',
    'baseline',
    'kagi',
    'line_break',
    'point_figure',
  ] as const) {
    const stored = value[section];
    if (!isRecord(stored)) continue;
    const fallback = defaults[section] ?? {};
    const kept: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(stored)) {
      if (section === 'scales' && key === 'labels') {
        if (!isRecord(item)) continue;
        const labels: Record<string, boolean> = {};
        for (const [label, on] of Object.entries(item)) {
          if (
            label in DEFAULT_CHART_SETTINGS.scales.labels &&
            typeof on === 'boolean'
          ) {
            labels[label] = on;
          }
        }
        if (Object.keys(labels).length > 0) kept.labels = labels;
        continue;
      }
      if (!(key in fallback)) continue;
      if (validField(`${section}.${key}`, item, fallback[key])) {
        kept[key] = item;
      }
    }
    if (Object.keys(kept).length > 0) out[section] = kept;
  }
  if (isRecord(value.trading)) {
    const trading: Record<string, boolean | string | number> = {};
    for (const [key, item] of Object.entries(value.trading).slice(0, 32)) {
      if (
        typeof item === 'boolean' ||
        typeof item === 'string' ||
        (typeof item === 'number' && Number.isFinite(item))
      ) {
        trading[key] = item;
      }
    }
    if (typeof trading.positions !== 'boolean') delete trading.positions;
    if (typeof trading.orders !== 'boolean') delete trading.orders;
    if (Object.keys(trading).length > 0) out.trading = trading;
  }
  if (isRecord(value.colors)) {
    const colors: Record<string, ChartColors> = {};
    for (const theme of ['dark', 'light'] as const) {
      const clean = cleanColors(value.colors[theme]);
      if (clean) colors[theme] = clean;
    }
    if (Object.keys(colors).length > 0) out.colors = colors;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

/**
 * Resolves settings against the factory defaults.
 * @param settings Stored settings (untrusted), or undefined.
 * @return Every non-colour value; invalid stored values give their default.
 */
export function resolveChartSettings(settings: unknown): ResolvedChartSettings {
  const clean = sanitizeChartSettings(settings) ?? {};
  const d = DEFAULT_CHART_SETTINGS;
  // Sanitizing keeps only booleans, strings and numbers.
  const trading: TradingSettings = {...d.trading};
  for (const [key, value] of Object.entries(clean.trading ?? {})) {
    if (value !== undefined) trading[key] = value;
  }
  return {
    symbol: {...d.symbol, ...clean.symbol},
    status_line: {...d.status_line, ...clean.status_line},
    scales: {
      ...d.scales,
      ...clean.scales,
      labels: {...d.scales.labels, ...clean.scales?.labels},
    },
    lines: {...d.lines, ...clean.lines},
    canvas: {...d.canvas, ...clean.canvas},
    trading,
    events: {...d.events, ...clean.events},
    renko: {...d.renko, ...clean.renko},
    baseline: {...d.baseline, ...clean.baseline},
    kagi: {...d.kagi, ...clean.kagi},
    line_break: {...d.line_break, ...clean.line_break},
    point_figure: {...d.point_figure, ...clean.point_figure},
  };
}

/**
 * Returns the user colours of one theme.
 * @param settings Stored settings (untrusted), or undefined.
 * @param theme Theme shown.
 * @return Valid colours of that theme; an omitted key follows the theme.
 */
export function themeColors(
  settings: unknown,
  theme: ChartThemeName
): ChartColors {
  return sanitizeChartSettings(settings)?.colors?.[theme] ?? {};
}

/** A change to some settings; a null colour returns it to the theme's. */
export interface ChartSettingsPatch {
  /** Symbol tab values. */
  symbol?: Partial<Section<'symbol'>>;
  /** Status line values. */
  status_line?: Partial<Section<'status_line'>>;
  /** Price scale values; labels merge with the stored labels. */
  scales?: Partial<Omit<Section<'scales'>, 'labels'>> & {
    labels?: Partial<ScaleLabels>;
  };
  /** Grid, crosshair, watermark and text values. */
  lines?: Partial<Section<'lines'>>;
  /** Background and margins. */
  canvas?: Partial<Section<'canvas'>>;
  /** Trading options. */
  trading?: Record<string, boolean | string | number>;
  /** Event marks. */
  events?: Partial<Section<'events'>>;
  /** Renko display values; a null brick size returns to automatic. */
  renko?: Partial<Section<'renko'>>;
  /** Baseline style values; a null level returns it to its default. */
  baseline?: {level_percent?: number | null};
  /** Kagi display values; a null reversal returns to automatic. */
  kagi?: Partial<Section<'kagi'>>;
  /** Line Break values; a null count returns it to its default. */
  line_break?: {lines?: number | null};
  /** Point & Figure values; a null box size returns to automatic, a null reversal to its default. */
  point_figure?: {box_size?: number | null; reversal?: number | null};
  /** Colours by theme; null removes a colour. */
  colors?: Partial<
    Record<ChartThemeName, Partial<Record<ChartColorKey, string | null>>>
  >;
}

/**
 * Applies a patch to stored settings (pure).
 * @param settings Stored settings, or undefined.
 * @param patch Values to change.
 * @return Clean merged settings, or undefined when nothing is left.
 */
export function patchChartSettings(
  settings: ChartSettings | undefined,
  patch: ChartSettingsPatch
): ChartSettings | undefined {
  const base = sanitizeChartSettings(settings) ?? {};
  const merged: Record<string, unknown> = {...base};
  for (const section of [
    'symbol',
    'status_line',
    'lines',
    'canvas',
    'trading',
    'events',
    'renko',
    'baseline',
    'kagi',
    'line_break',
    'point_figure',
  ] as const) {
    const change = patch[section];
    if (change) merged[section] = {...base[section], ...change};
  }
  if (patch.scales) {
    const {labels, ...rest} = patch.scales;
    merged.scales = {
      ...base.scales,
      ...rest,
      ...(labels || base.scales?.labels
        ? {labels: {...base.scales?.labels, ...labels}}
        : {}),
    };
  }
  if (patch.colors) {
    const colors: Record<string, Record<string, string>> = {
      dark: {...base.colors?.dark},
      light: {...base.colors?.light},
    };
    for (const theme of ['dark', 'light'] as const) {
      for (const [key, color] of Object.entries(patch.colors[theme] ?? {})) {
        if (color === null) delete colors[theme]?.[key];
        else if (colors[theme]) colors[theme][key] = color;
      }
    }
    merged.colors = colors;
  }
  return sanitizeChartSettings(merged);
}

/**
 * Returns whether two settings resolve to the same chart (colours compared
 * per theme).
 * @param a Settings.
 * @param b Settings.
 * @return True when they look the same.
 */
export function sameChartSettings(a: unknown, b: unknown): boolean {
  return (
    JSON.stringify(resolveChartSettings(a)) ===
      JSON.stringify(resolveChartSettings(b)) &&
    JSON.stringify(sanitizeChartSettings(a)?.colors ?? {}) ===
      JSON.stringify(sanitizeChartSettings(b)?.colors ?? {})
  );
}

/** Storage key of the user's default settings for new charts. */
export const CHART_DEFAULTS_STORAGE_KEY = 'joseph.chartDefaults.v1';

/** The user's default settings for new charts, kept per browser. */
export class ChartDefaultsRepository {
  /**
   * Creates the repository.
   * @param storage Storage holding the defaults.
   */
  constructor(private readonly storage: ChartDefaultsStorage) {}

  /**
   * Loads the saved defaults.
   * @return Clean settings, or undefined when none are saved (factory
   *     defaults apply).
   */
  load(): ChartSettings | undefined {
    try {
      const raw = this.storage.getItem(CHART_DEFAULTS_STORAGE_KEY);
      return raw ? sanitizeChartSettings(JSON.parse(raw)) : undefined;
    } catch {
      return undefined;
    }
  }

  /**
   * Saves settings as the defaults; undefined returns to the factory
   * defaults.
   * @param settings Settings to save.
   */
  save(settings: ChartSettings | undefined): void {
    const clean = sanitizeChartSettings(settings);
    // An empty value reads as "nothing saved".
    this.storage.setItem(
      CHART_DEFAULTS_STORAGE_KEY,
      clean ? JSON.stringify(clean) : ''
    );
  }
}
