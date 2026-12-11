# Drawing migration

How saved Terminal drawings move to the Rust drawing core
(`crates/drawing-core`) without losing anything. It implements the
"繪圖資料遷移" paragraph of the [migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md).
The Terminal renderer does not use the Rust core yet; the two keep the same
document contract and rules (schema 2, interval visibility, lock rules).

## What is migrated

Drawings are contract `DrawingDocument`s (schema 2; schema 0 and 1 are read
and upgraded) kept per instrument:
in browser storage as a `DrawingCollection`, and in workspace export files
(format 2) next to the workspace document. Each has a `tool_id` from one of
two families:

- **52 first-party tools** (`drawing-tools/src/<tool>`), such as `trendline`.
  A directory may hold variants of one tool (the Schiff pitchforks in
  `pitchfork/`, the info line in `trendline/`, both volume profiles in
  `volume-profile/`).
- **86 `reference.<kind>` ids** of the MIT `lightweight-charts-drawing@0.6.2`
  package (`drawing-tools/src/reference`). 71 kinds are still drawn by the
  package; the 15 kinds below are drawn by first-party code.

`crates/drawing-core/data/drawing-kinds.json` lists all 138 ids with their
anchor rules. `node tools/drawing_reference_kinds.mjs` regenerates it, together
with the round-trip fixtures under `crates/drawing-core/tests/fixtures`: one
drawing per reference kind, placed by the package itself, and one per
first-party tool. In a checkout without `node_modules`, pass
`--package <installed lightweight-charts-drawing>`; `--check` only compares.
The `migration_table` test fails when the table and the list disagree, when
the list is stale against the first-party sources or the pinned package
version (or the installed package's `DrawingKind` union), or when the 40
tools drift from `joseph-terminal-keymap`.

## Schema 2: visibility on intervals

Schema 2 adds `intervals`, the shape of a study's interval visibility
(`StudyIntervals`): per unit (seconds, minutes, hours, days, weeks, months)
`enabled` and an inclusive `from`–`to` count. Absent or null shows the
drawing on every interval. A drawing shows on chart timeframe T when its
legacy `timeframe` is null or T, and `intervals` is null or T's unit is
enabled with its count inside the range; a timeframe that cannot be read
counts as shown. Off-interval drawings are not drawn, hit, box-selected or
kept selected. Changing `intervals` is a content edit: locked drawings
refuse it. Both cores implement the same rules (`intervals.ts` in
`@joseph/drawing-core`, `intervals.rs` in the crate).

- **Upgrade 1 → 2**, on read: `schema_version` becomes 2. A schema-1
  drawing scoped to one timeframe (`timeframe` set) gets `intervals` showing
  only that timeframe, and `timeframe` becomes null. A null timeframe adds
  no key. Schema 0 chains through 1.
- **Rust** keeps the copy-on-write rule: the upgrade is written only when
  the drawing changes, and `original_json()` keeps the old bytes. The
  Terminal writes every drawing it saves as schema 2.
- Schema 3 and later are `newer-schema`; malformed intervals are `invalid`
  (Rust) or refused on import (Terminal).
- The contract accepts `schema_version` 1 or 2 (unchanged Rust write-back
  keeps schema-1 bytes); `DrawingCollection` stays at 1.

## First-party replacements of reference kinds

These reference kinds no longer need the package (WP-B14). New drawings
use the first-party id; drawings stored under the reference id open with a
hidden first-party alias that reads the package's style keys where the
first-party fields are absent, and never rewrites them:

| Reference kind | First-party id |
| --- | --- |
| `cross-line`, `flat-top-bottom`, `info-line` | same name |
| `schiff-pitchfork`, `modified-schiff-pitchfork` | same name (`pitchfork` with `props.fork`) |
| `elliott-triangle` | `elliott-triangle` |
| `fixed-range-volume-profile`, `anchored-volume-profile` | same name (volume from the loaded bars, until `builtin:volume_profile` exists) |
| `date-range`, `date-and-price-range` | `date-range`, `date-price-range` |
| `highlighter`, `callout`, `price-label`, `arrow-mark-up`, `arrow-mark-down` | same name |

The 71 remaining reference kinds still depend on the package; removing it
(proposal line 131) turns those into unsupported placeholders.

## Compatibility statuses

The object tree shows one status per object (`Compat` in `drawing.rs`):

| Status | Meaning | Editable | Written back |
| --- | --- | --- | --- |
| `native` | Stored under the Rust tool's own id | yes | changed fields only |
| `alias` | Legacy id with equivalent anchors, geometry, handles and hit-testing | yes | under its own id, changed fields only |
| `no-equivalent` | Known kind with no Rust tool | no (delete only) | byte for byte |
| `unknown-tool` | Id in no table, such as a removed plugin | no (delete only) | byte for byte |
| `newer-schema` | Written by a newer drawing schema | no (delete only) | byte for byte |
| `invalid` | Malformed, outside contract limits, wrong instrument, repeated id | no (delete only) | byte for byte |

New Rust drawings are stored under an id the current Terminal renders for
that tool: the first-party id where one exists and `reference.*` otherwise,
so today's Terminal can open them. The Web Terminal's shortcuts arm the tool
its toolbar shows (`ACTION_COMMANDS` in `terminal-shell/src/keymap.ts`,
mostly `reference.*`); a test checks that every such id is in the table and
reads back as the shortcut's Rust tool, or stays opaque (XABCD, the Elliott
correction and triangle, the reference positions and ellipse).

## Mapping table

Of the 52 first-party ids, 37 are `native`. `info-line` (trend line with
stats), `schiff-pitchfork` and `modified-schiff-pitchfork` (pitchfork kinds)
are `alias`. The 12 without an equivalent are `arc`, `circle`, `curve`,
`elliott-correction`, `elliott-triangle`, `fib-circles`, `gann-box`,
`gann-fan`, `rotated-rectangle`, `triangle-pattern`, `xabcd-pattern` and
`zone-box`. `polyline` is the Path tool, `regression-channel` the regression
trend, and `fib-time-zones` the Fib time zone. The Rust cross line, flat
top/bottom, volume profiles, date ranges, highlighter, callout, price label
and arrow marks are stored under their first-party ids.

Reference kinds:

| Status | Reference kinds (`reference.` omitted) |
| --- | --- |
| `native` (0) | — |
| `alias` (37) | `cross-line`, `flat-top-bottom`, `arrow-mark-up`, `arrow-mark-down`, `price-label`, `date-range`, `date-and-price-range`, `highlighter`, `callout`, `fixed-range-volume-profile`, `anchored-volume-profile`, `horizontal-line`, `horizontal-ray`, `vertical-line`, `trend-line`, `ray`, `extended-line`, `info-line` (trend line with stats), `arrow`, `rectangle`, `triangle`, `parallel-channel`, `pitchfork`, `schiff-pitchfork` and `modified-schiff-pitchfork` (pitchfork kinds), `fib-retracement`, `trend-based-fib-extension`, `fib-time-zone`, `price-range`, `abcd-pattern`, `head-and-shoulders`, `elliott-impulse`, `path`, `brush`, `text`, `regression-trend`, `anchored-vwap` |
| `no-equivalent` (49) | Gann: `gann-fan`, `gann-box`, `gann-square-fixed`, `gann-square`. Fibonacci variants: `fib-circles`, `fib-speed-resistance-fan`, `fib-speed-resistance-arcs`, `fib-spiral`, `fib-wedge`, `fib-channel`, `trend-based-fib-time`, `pitchfan`, `inside-pitchfork`. Shapes: `circle`, `ellipse` (three-point rotated), `rotated-rectangle`, `curve`, `arc`, `double-curve`, `sector`, `disjoint-channel`, `cyclic-lines`, `sine-line`, `time-cycles`, `polyline` (may close into a filled polygon), `arrow-marker`, `trend-angle`. Patterns: `xabcd-pattern`, `cypher-pattern`, `triangle-pattern`, `three-drives-pattern`, `elliott-correction`, `elliott-triangle`, `elliott-double-combo`, `elliott-triple-combo`. Forecasting: `long-position`, `short-position` (stop and target are tick offsets in `reference_style`, not anchors), `position-forecast`, `bar-pattern`, `ghost-feed` (geometry from data or a random seed). Annotations: `flag-mark`, `note`, `pin`, `comment`, `price-note`, `signpost`, `font-icon`, `table`, `image` |

The `TABLE` in `crates/drawing-core/src/migration.rs` gives the reason for
each row. **Downgrade decision for tables, images and the other read-only
kinds:** they stay listed, can be deleted and undeleted, and are exported
unchanged until a Rust tool that matches them exists. They cannot be edited
or redrawn by the Rust core. Rebuilding them is out of scope for this step.

AVWAP, the volume profiles and the regression trend keep only their anchors.
Their values come from indicator computations named by `study::study_ref`:
`builtin:anchored_vwap`, `builtin:regression_channel` and
`builtin:volume_profile`. The market engine does not ship
`builtin:volume_profile` yet, so until it does the volume profiles draw only
their range.

## Lossless rules

- **Copy-on-write.** Each imported drawing keeps its original bytes. It
  writes them back as long as it equals what was read, which includes after
  its edits are undone. A changed drawing rewrites only the changed fields
  in its original entry list. Unknown fields, `props` keys the core does not
  own (`reference_style`, `reference_data`, ...), number spellings and key
  order stay as read.
- **Older schemas (0 and 1)** are upgraded to schema 2 in memory, as the
  Terminal's `migrateV0ToV1` and `migrateV1ToV2` do. The upgrade is written
  only once the drawing changes, and `original_json()` keeps the old bytes.
- **Files.** `import::import` reads starter (format 0), workspace v1/v2
  (format 1), export (format 2) and stored-collection files. The workspace
  layout is never touched, whatever its version. Newer export versions
  are kept whole. Nothing is dropped. Collections the Terminal's importer
  would refuse, such as an invalid or repeated instrument, are kept
  verbatim. While nothing changes, `export()` returns the imported text
  byte for byte. Re-importing an export gives equal documents and the same
  bytes again.
- **Opaque payloads** are never rewritten. The round-trip tests check every
  `no-equivalent` reference kind byte for byte through an edit of other
  drawings, an export and a re-import.
