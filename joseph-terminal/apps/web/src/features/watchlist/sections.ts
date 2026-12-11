/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure edits of a watchlist's sections: move a row (within or
 * between sections), add, rename, fold and remove sections. Each returns new
 * sections for a `PUT /v1/watchlists/{id}`; the input is never changed.
 */

import type {Watchlist, WatchlistSection} from '@joseph/contracts';

/**
 * Lists every instrument of a list in display order.
 * @param list Watchlist.
 * @return Instrument ids of every section, in order.
 */
export function instrumentsOf(list: Pick<Watchlist, 'sections'>): string[] {
  return list.sections.flatMap(section => section.instrument_ids);
}

/**
 * Returns the smallest unused section id `s<n>`, as the service assigns.
 * @param sections Current sections.
 * @return New section id.
 */
export function nextSectionId(sections: readonly WatchlistSection[]): string {
  const used = new Set(sections.map(section => section.section_id));
  let number = 1;
  while (used.has(`s${number}`)) {
    number += 1;
  }
  return `s${number}`;
}

/**
 * Copies sections so an edit never changes the caller's list.
 * @param sections Sections.
 * @return Deep copy.
 */
function copy(sections: readonly WatchlistSection[]): WatchlistSection[] {
  return sections.map(section => ({
    ...section,
    instrument_ids: [...section.instrument_ids],
  }));
}

/**
 * Moves an instrument to a position of a section.
 * @param sections Current sections.
 * @param instrumentId Instrument to move.
 * @param sectionId Target section.
 * @param index Position in the target section once the instrument is out
 *     of it (clamped; past the end appends).
 * @return New sections, or a copy of the old ones when the instrument or
 *     section is unknown.
 */
export function moveInstrument(
  sections: readonly WatchlistSection[],
  instrumentId: string,
  sectionId: string,
  index: number
): WatchlistSection[] {
  const next = copy(sections);
  const target = next.find(section => section.section_id === sectionId);
  const source = next.find(section =>
    section.instrument_ids.includes(instrumentId)
  );
  if (!target || !source) return next;
  source.instrument_ids = source.instrument_ids.filter(
    id => id !== instrumentId
  );
  const at = Math.max(0, Math.min(index, target.instrument_ids.length));
  target.instrument_ids.splice(at, 0, instrumentId);
  return next;
}

/**
 * Moves an instrument one row up or down in display order; past the edge
 * of its section it joins the end of the previous (or the start of the
 * next) section.
 * @param sections Current sections.
 * @param instrumentId Instrument to move.
 * @param delta 1 moves up, 1 moves down.
 * @return New sections; unchanged at the top or bottom of the list.
 */
export function stepInstrument(
  sections: readonly WatchlistSection[],
  instrumentId: string,
  delta: -1 | 1
): WatchlistSection[] {
  const at = sections.findIndex(section =>
    section.instrument_ids.includes(instrumentId)
  );
  const section = sections[at];
  if (!section) return copy(sections);
  const index = section.instrument_ids.indexOf(instrumentId);
  const inside = index + delta;
  if (inside >= 0 && inside < section.instrument_ids.length) {
    return moveInstrument(sections, instrumentId, section.section_id, inside);
  }
  const neighbour = sections[at + delta];
  if (!neighbour) return copy(sections);
  return moveInstrument(
    sections,
    instrumentId,
    neighbour.section_id,
    delta < 0 ? neighbour.instrument_ids.length : 0
  );
}

/**
 * Appends a titled section.
 * @param sections Current sections.
 * @param title Section title.
 * @return New sections with the new one last.
 */
export function addSection(
  sections: readonly WatchlistSection[],
  title: string
): WatchlistSection[] {
  return [
    ...copy(sections),
    {
      section_id: nextSectionId(sections),
      title: title.trim(),
      collapsed: false,
      instrument_ids: [],
    },
  ];
}

/**
 * Renames a section.
 * @param sections Current sections.
 * @param sectionId Section to rename.
 * @param title New title.
 * @return New sections.
 */
export function renameSection(
  sections: readonly WatchlistSection[],
  sectionId: string,
  title: string
): WatchlistSection[] {
  return copy(sections).map(section =>
    section.section_id === sectionId
      ? {...section, title: title.trim()}
      : section
  );
}

/**
 * Folds or unfolds a section.
 * @param sections Current sections.
 * @param sectionId Section to toggle.
 * @return New sections.
 */
export function toggleSection(
  sections: readonly WatchlistSection[],
  sectionId: string
): WatchlistSection[] {
  return copy(sections).map(section =>
    section.section_id === sectionId
      ? {...section, collapsed: !section.collapsed}
      : section
  );
}

/**
 * Removes a section; its rows join the section above (or, for the first
 * section, the one below, which then leads the list).
 * @param sections Current sections.
 * @param sectionId Section to remove.
 * @return New sections; unchanged when it is the only section.
 */
export function removeSection(
  sections: readonly WatchlistSection[],
  sectionId: string
): WatchlistSection[] {
  const next = copy(sections);
  const at = next.findIndex(section => section.section_id === sectionId);
  const removed = next[at];
  if (!removed || next.length === 1) return next;
  next.splice(at, 1);
  const heir = next[Math.max(0, at - 1)];
  if (heir) {
    heir.instrument_ids =
      at === 0
        ? [...removed.instrument_ids, ...heir.instrument_ids]
        : [...heir.instrument_ids, ...removed.instrument_ids];
  }
  return next;
}

/**
 * Empties every section of a list, keeping the sections.
 * @param sections Current sections.
 * @return New sections without instruments.
 */
export function clearSections(
  sections: readonly WatchlistSection[]
): WatchlistSection[] {
  return copy(sections).map(section => ({...section, instrument_ids: []}));
}
