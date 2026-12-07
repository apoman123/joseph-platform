/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Rewrites saved studies of retired catalog ids
 * (`CatalogList.aliases`): the engine still runs a retired id, but the
 * terminal moves the study onto the id that replaced it, so its settings,
 * legend and styles follow the current script.
 *
 * Inputs are translated exactly like the engine's `catalog.Alias.translate`:
 * names the target declares pass through, renamed inputs take their new
 * name (with their text values mapped first), and dropped inputs go. The
 * terminal also keeps what the engine has to drop: a retired color input
 * becomes the color of the plot it colored, a retired level input the
 * value of that level, and saved per-plot colors and styles follow renamed
 * plots.
 */

import type {CatalogAlias} from '@joseph/contracts';
import {withStudyStyle} from './study-style';
import type {StudyState} from './workspace';

/** Hex colors accepted as plot colors. */
const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;

/**
 * Renames the keys of a map by a rename table.
 * @param values Map to rename.
 * @param renames Old key to new key.
 * @return The renamed map and whether any key changed.
 */
function renameKeys<T>(
  values: Readonly<Record<string, T>>,
  renames: Readonly<Record<string, string | undefined>>
): {values: Record<string, T>; changed: boolean} {
  let changed = false;
  const renamed: Record<string, T> = {};
  for (const [key, value] of Object.entries(values)) {
    const target = renames[key];
    if (target !== undefined && target !== key) changed = true;
    renamed[target ?? key] = value;
  }
  return {values: renamed, changed};
}

/**
 * Rewrites a study of a retired id onto its alias target.
 * @param study Saved study whose `script_id` is the alias key.
 * @param alias The catalog alias of that id.
 * @param declared Inputs the target declares (only the names are read).
 * @return The rewritten study, or null when it already matches the
 *     target (an alias of an id to itself with no retired inputs left), so
 *     callers can apply it repeatedly.
 */
export function applyStudyAlias(
  study: StudyState,
  alias: CatalogAlias,
  declared: Readonly<Record<string, unknown>>
): StudyState | null {
  const removed = new Set([
    ...Object.keys(alias.colors),
    ...Object.keys(alias.levels),
    ...alias.dropped,
  ]);
  const base = withStudyStyle(study);
  const inputs: Record<string, unknown> = {};
  // Saved plot colors win over retired color inputs, as they did when
  // painted, so they are renamed first.
  const renamedColors = renameKeys(
    base.colors as Record<string, string>,
    alias.plots
  );
  const colors = renamedColors.values;
  const levels = {...base.style.levels};
  let changed = study.script_id !== alias.script_id;
  for (const [name, raw] of Object.entries(study.inputs)) {
    if (name in declared && !(name in alias.inputs)) {
      inputs[name] = raw;
      continue;
    }
    const plot = alias.colors[name];
    const level = alias.levels[name];
    if (removed.has(name)) {
      changed = true;
      if (plot !== undefined && typeof raw === 'string') {
        if (HEX_COLOR.test(raw) && colors[plot] === undefined) {
          colors[plot] = raw;
        }
      } else if (level !== undefined && typeof raw === 'number') {
        levels[level] = {...levels[level], value: raw};
      }
      continue;
    }
    const mapped = alias.values[name];
    const value =
      typeof raw === 'string' && mapped && raw in mapped ? mapped[raw] : raw;
    const target = alias.inputs[name] ?? name;
    if (target !== name || value !== raw) changed = true;
    inputs[target] = value;
  }
  const renamedPlots = renameKeys(base.style.plots, alias.plots);
  if (!changed && !renamedColors.changed && !renamedPlots.changed) {
    return null;
  }
  return {
    ...base,
    script_id: alias.script_id,
    inputs,
    colors,
    style: {...base.style, plots: renamedPlots.values, levels},
  };
}
