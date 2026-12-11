// Copyright 2026 Joseph Platform contributors
// SPDX-License-Identifier: MIT

/**
 * @fileoverview Generates the drawing inventory and migration fixtures that
 * `crates/drawing-core` checks its migration table against.
 *
 * Inputs (read-only):
 * - the `lightweight-charts-drawing` package the Terminal's reference bridge
 *   (`joseph-terminal/packages/drawing-tools/src/reference/index.ts`) loads:
 *   its `OVERLAY_SPECS` is the list of `reference.*` kinds;
 * - the first-party tool manifests under
 *   `joseph-terminal/packages/drawing-tools/src/<tool>/index.ts`.
 *
 * Outputs:
 * - `crates/drawing-core/data/drawing-kinds.json`: every stored tool id with
 *   its anchor rules;
 * - `crates/drawing-core/tests/fixtures/reference-export.json`: a workspace
 *   export (format 2) with one drawing per `reference.*` kind, placed with
 *   the package's own placement rules and serialized as the bridge's
 *   `geometryPatch` does;
 * - `crates/drawing-core/tests/fixtures/first-party-export.json`: one
 *   drawing per first-party tool plus the legacy and future payloads the
 *   importer must keep.
 *
 * Usage, from the repository root after `pnpm --dir joseph-terminal install`:
 *
 *     node tools/drawing_reference_kinds.mjs [--check] [--package <dir>]
 *
 * `--check` writes nothing and exits 1 when a checked-in file differs.
 * `--package` points at an installed copy of the package when this checkout
 * has no `node_modules` (for example a Git worktree).
 */

import {readFileSync, readdirSync, writeFileSync, existsSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const TOOLS_DIR = join(ROOT, 'joseph-terminal/packages/drawing-tools');
const OUT_KINDS = join(ROOT, 'crates/drawing-core/data/drawing-kinds.json');
const OUT_REFERENCE = join(
  ROOT,
  'crates/drawing-core/tests/fixtures/reference-export.json'
);
const OUT_FIRST_PARTY = join(
  ROOT,
  'crates/drawing-core/tests/fixtures/first-party-export.json'
);

/** Instrument every fixture drawing belongs to. */
const INSTRUMENT = 'binance:perp:BTCUSDT';

/** First bar time of the fixture chart, UTC epoch milliseconds. */
const FIRST_BAR_MS = 1_795_000_020_000;

/** Fixture bar duration in milliseconds. */
const BAR_MS = 60_000;

/**
 * Parses the command line.
 * @param {!Array<string>} argv Arguments after the script name.
 * @return {{check: boolean, packageDir: string}} Options.
 */
function parseArgs(argv) {
  let check = false;
  let packageDir = join(TOOLS_DIR, 'node_modules/lightweight-charts-drawing');
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--check') check = true;
    else if (argv[i] === '--package') packageDir = resolve(argv[++i] ?? '');
    else throw new Error(`Unknown argument ${argv[i]}`);
  }
  return {check, packageDir};
}

/**
 * Returns the package version the Terminal pins.
 * @return {string} Exact version from drawing-tools' package.json.
 */
function pinnedVersion() {
  const manifest = JSON.parse(
    readFileSync(join(TOOLS_DIR, 'package.json'), 'utf8')
  );
  return manifest.dependencies['lightweight-charts-drawing'];
}

/**
 * Lists the first-party tool manifests from their TypeScript sources.
 * @return {!Array<!Object>} Tool id, version, anchor count and creation mode,
 *     sorted by tool id.
 */
function firstPartyTools() {
  const tools = [];
  const src = join(TOOLS_DIR, 'src');
  for (const name of readdirSync(src).sort()) {
    const file = join(src, name, 'index.ts');
    if (name === 'reference' || !existsSync(file)) continue;
    const text = readFileSync(file, 'utf8');
    // A directory may declare several tools (variants such as the Schiff
    // pitchforks): each manifest runs from its `id` to its `anchorCount`.
    const manifest =
      /\n\s*id: '([^']+)',((?:\n(?!\s*id: ')[^\n]*)*?)\n\s*anchorCount: (\d+),((?:\n\s*(?:creation|maxAnchors|hotkey|hidden): [^\n]*)*)/g;
    for (const match of text.matchAll(manifest)) {
      const [, id, , count, rest] = match;
      const creation = /creation: '([^']+)'/.exec(rest ?? '')?.[1] ?? 'clicks';
      tools.push({
        tool_id: id,
        anchor_count: Number(count),
        creation,
      });
    }
  }
  return tools.sort((a, b) => a.tool_id.localeCompare(b.tool_id));
}

/**
 * Builds the coordinate port the bridge's `coordinates()` would build for the
 * fixture chart: one bar every ten pixels, five pixels per price unit.
 * @return {!Object} `Coords` of the package.
 */
function fixtureCoords() {
  const bars = Array.from({length: 100}, (_, index) => ({
    time: (FIRST_BAR_MS + index * BAR_MS) / 1000,
    open: 120 + index / 10,
    high: 125 + index / 10,
    low: 115 + index / 10,
    close: 122 + index / 10,
    volume: 100 + index,
  }));
  const timeToX = seconds => (seconds * 1000 - FIRST_BAR_MS) / 6000;
  const xToTime = x => (FIRST_BAR_MS + x * 6000) / 1000;
  return {
    priceToY: price => (200 - price) * 5,
    yToPrice: y => 200 - y / 5,
    timeToX,
    xToTime,
    isLog: () => false,
    barAt: time => [...bars].reverse().find(bar => bar.time <= time) ?? null,
    timeToBarIndex: time => (time * 1000 - FIRST_BAR_MS) / BAR_MS,
    barIndexToTime: index => (FIRST_BAR_MS + index * BAR_MS) / 1000,
    bars: () => bars,
    visibleTimeRange: () => ({from: xToTime(0), to: xToTime(1000)}),
    indicatorValuesAt: () => [],
    pipSize: () => 0.01,
    addPriceLine: () => {
      throw new Error('not used');
    },
    removePriceLine: () => {},
    zoomToScreenRect: () => {},
    formatTime: time => new Date(time * 1000).toISOString(),
    timeAxis: () => ({
      height: 0,
      width: 1000,
      fontSize: 12,
      fontFamily: 'system-ui',
    }),
    timeInfo: () => ({timeZone: 'UTC', intraday: true}),
  };
}

/**
 * Writes a display coordinate as the bridge's `pointPrice` does.
 * @param {number} value Finite display price.
 * @return {string} Plain decimal text.
 */
function pointPrice(value) {
  const text = String(value);
  if (!/e/i.test(text)) return text;
  return value.toFixed(20).replace(/\.?0+$/, '');
}

/**
 * Returns a drawing document with the fields `createDrawing` writes.
 * @param {string} id Drawing id.
 * @param {string} toolId Stored tool id.
 * @param {!Array<!Object>} anchors Anchors.
 * @param {!Object} style Contract style.
 * @param {!Object} props Tool props.
 * @param {?string} text Text, or null.
 * @param {number} zIndex Paint order.
 * @return {!Object} Contract `DrawingDocument`.
 */
function documentOf(id, toolId, anchors, style, props, text, zIndex) {
  return {
    schema_version: 1,
    drawing_id: id,
    tool_id: toolId,
    tool_version: 1,
    instrument_id: INSTRUMENT,
    timeframe: null,
    anchors,
    style,
    text,
    props,
    locked: false,
    visible: true,
    z_index: zIndex,
    created_at_ms: 1_795_000_000_000,
    updated_at_ms: 1_795_000_000_000,
  };
}

/**
 * Places one drawing per reference kind as the bridge's `place` does.
 * @param {!Object} lib The package module.
 * @return {!Array<!Object>} Contract drawing documents in catalog order.
 */
function referenceDrawings(lib) {
  const coords = fixtureCoords();
  return Object.keys(lib.OVERLAY_SPECS).map((kind, index) => {
    const spec = lib.OVERLAY_SPECS[kind];
    const points = Array.from({length: spec.pointCount}, (_, i) => ({
      time: (FIRST_BAR_MS + 600_000 + i * 300_000) / 1000,
      price: 125 + i * 3,
    }));
    const placed =
      lib.finishPlacement(kind, points, coords, {w: 1000, h: 500}, {
        glyph: '★',
      }) ?? lib.buildNewDrawing(kind, points);
    if (!placed) throw new Error(`${kind} cannot be placed`);
    const {points: placedPoints, style, kind: _kind, ...data} = placed;
    const resolved = style ?? lib.defaultStyleFor(kind);
    const text = spec.textEditable ? `${kind} note` : (placed.text ?? null);
    return documentOf(
      `ref-${kind}`,
      `reference.${kind}`,
      placedPoints.map(point => ({
        time_ms: Math.round(point.time * 1000),
        price: pointPrice(point.price),
      })),
      {
        color: resolved.color,
        line_width: Math.max(1, Math.min(50, Math.round(resolved.width))),
        line_style: resolved.lineStyle,
      },
      {reference_style: resolved, reference_data: data},
      text,
      index
    );
  });
}

/**
 * Synthesizes one drawing per first-party tool from its manifest, plus the
 * payloads an importer must keep: a legacy v0 drawing, a newer schema, an
 * unknown tool and a malformed document.
 * @param {!Array<!Object>} tools First-party manifests.
 * @return {{drawings: !Array<!Object>, opaque: !Array<!Object>}} Collection
 *     contents.
 */
function firstPartyDrawings(tools) {
  const drawings = tools.map((tool, index) => {
    const count = tool.creation === 'clicks' ? tool.anchor_count : 5;
    const anchors = Array.from({length: count}, (_, i) => ({
      time_ms: FIRST_BAR_MS + 600_000 + i * 300_000,
      price: String(125 + ((i * 7) % 5) * 1.5),
    }));
    if (tool.tool_id === 'long-position' || tool.tool_id === 'short-position') {
      const up = tool.tool_id === 'long-position';
      anchors.push(
        {time_ms: FIRST_BAR_MS + 2_040_000, price: up ? '127.5' : '122.5'},
        {time_ms: FIRST_BAR_MS + 2_040_000, price: up ? '123.75' : '126.25'}
      );
    }
    const props = tool.tool_id.startsWith('fib-')
      ? {levels: ['0', '0.236', '0.382', '0.5', '0.618', '0.786', '1']}
      : {};
    const text = tool.tool_id === 'text' ? 'Breakout\nretest' : null;
    return documentOf(
      `fp-${tool.tool_id}`,
      tool.tool_id,
      anchors,
      {color: '#e66fd2', line_width: 2, line_style: 'solid'},
      props,
      text,
      index
    );
  });
  drawings.push(
    {id: 'legacy-v0', tool: 'trendline', instrument: INSTRUMENT, points: [
      {t: FIRST_BAR_MS, p: 120.5},
      {t: FIRST_BAR_MS + 120_000, p: 121},
    ], color: '#00ff00'},
    {
      ...documentOf(
        'unknown-tool',
        'removed-tool',
        [{time_ms: FIRST_BAR_MS, price: '120'}],
        {color: '#e66fd2', line_width: 1, line_style: 'solid'},
        {kept: {nested: [1, 2.50, 'x']}},
        null,
        90
      ),
      added_by_a_newer_build: true,
    },
    {schema_version: 3, drawing_id: 'future', shape: 'from a newer build'},
    {
      ...documentOf(
        'bad-style',
        'trendline',
        [{time_ms: FIRST_BAR_MS, price: 'not a price'}],
        {color: 'magenta', line_width: 0, line_style: 'wavy'},
        {},
        null,
        91
      ),
    }
  );
  return {
    drawings,
    opaque: [{schema_version: 4, drawing_id: 'from-the-future', z: {keep: [true]}}],
  };
}

/**
 * Returns the workspace every fixture carries (schema v2 or v1).
 * @param {number} version Workspace schema version.
 * @return {!Object} Workspace document.
 */
function workspace(version) {
  const chart = {
    chart_id: 'chart-1',
    instrument_id: INSTRUMENT,
    timeframe: '1m',
    chart_type: 'candles',
    price_scale: 'linear',
    show_volume: true,
    link_group: null,
    feed_mode: 'AUTO',
    visible_range: null,
  };
  return {
    schema_version: version,
    workspace_id: 'fixture',
    name: 'Drawing migration fixture',
    layout: '1',
    sync: {crosshair: true, instrument: false, timeframe: false, viewport: false},
    active_chart_id: 'chart-1',
    charts: [
      version === 1
        ? {...chart, indicator_layers: [{plugin_id: 'ema', visible: true}]}
        : {...chart, studies: []},
    ],
    favorites: {timeframes: ['1m', '1h'], instruments: []},
    panels: {},
    updated_at_ms: 1_795_000_000_000,
  };
}

/**
 * Serializes an export file as `exportWorkspaceFile` does.
 * @param {!Object} workspaceDoc Workspace document.
 * @param {!Array<!Object>} collections Drawing collections.
 * @return {string} Pretty JSON with a trailing newline.
 */
function exportFile(workspaceDoc, collections) {
  const file = {
    format: 'joseph.workspace-export',
    schema_version: 2,
    exported_at_ms: 1_795_000_100_000,
    workspace: workspaceDoc,
    drawings: collections,
  };
  return `${JSON.stringify(file, null, 2)}\n`;
}

/**
 * Writes or checks one generated file.
 * @param {string} path Output path.
 * @param {string} text Expected content.
 * @param {boolean} check Whether to compare instead of writing.
 * @return {boolean} True when the file is current (or was written).
 */
function emit(path, text, check) {
  if (!check) {
    writeFileSync(path, text);
    return true;
  }
  const current = existsSync(path) ? readFileSync(path, 'utf8') : '';
  if (current !== text) console.error(`${path} is stale`);
  return current === text;
}

/**
 * Returns a seeded pseudo-random generator (mulberry32) so placement
 * randomness (the ghost feed's seed) gives the same fixture on every run.
 * @param {number} seed 32-bit seed.
 * @return {function(): number} Generator of values in [0, 1).
 */
function seededRandom(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Generates (or checks) every output. */
async function main() {
  const {check, packageDir} = parseArgs(process.argv.slice(2));
  Math.random = seededRandom(1);
  const manifest = JSON.parse(
    readFileSync(join(packageDir, 'package.json'), 'utf8')
  );
  const pinned = pinnedVersion();
  if (manifest.version !== pinned) {
    throw new Error(`Installed ${manifest.version}, Terminal pins ${pinned}`);
  }
  const lib = await import(
    pathToFileURL(join(packageDir, manifest.module)).href
  );
  const reference = Object.entries(lib.OVERLAY_SPECS).map(([kind, spec]) => ({
    tool_id: `reference.${kind}`,
    point_count: spec.pointCount,
    is_bbox: spec.isBbox,
    variable_length: spec.variableLength === true,
    freehand: spec.freehand === true,
    text_editable: spec.textEditable === true,
  }));
  const firstParty = firstPartyTools();
  const kinds = {
    generated_by: 'tools/drawing_reference_kinds.mjs',
    reference_source: {
      package: manifest.name,
      version: manifest.version,
      bridge: 'joseph-terminal/packages/drawing-tools/src/reference/index.ts',
    },
    first_party_source: 'joseph-terminal/packages/drawing-tools/src/*/index.ts',
    first_party: firstParty,
    reference,
  };
  const ok = [
    emit(OUT_KINDS, `${JSON.stringify(kinds, null, 2)}\n`, check),
    emit(
      OUT_REFERENCE,
      exportFile(workspace(2), [
        {instrument_id: INSTRUMENT, drawings: referenceDrawings(lib)},
      ]),
      check
    ),
    emit(
      OUT_FIRST_PARTY,
      exportFile(workspace(1), [
        {instrument_id: INSTRUMENT, ...firstPartyDrawings(firstParty)},
      ]),
      check
    ),
  ].every(Boolean);
  if (!ok) process.exit(1);
}

await main();
