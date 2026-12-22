/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drawing items of the chart context menu: "Remove
 * drawings" (one undo entry; locked drawings stay) and the hide-all and
 * lock-all modes.
 */

'use client';
import {removeAllDrawings} from '@joseph/drawing-core';
import type {ReadableStore} from '@joseph/feature-registry';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../../composition/runtime';
import {useStore} from '../../shell/react-bindings';

/**
 * Closes the chart context menu (it closes on Escape).
 */
function closeMenu(): void {
  window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}));
}

/**
 * Renders the drawing items for the chart last right-clicked.
 * @param props Runtime and the chart the menu belongs to.
 * @return Menu items, or nothing before a right-click.
 */
export function RemoveDrawingsMenuItem({
  runtime,
  menuChart,
}: {
  runtime: TerminalRuntime;
  menuChart: ReadableStore<string | null>;
}): ReactElement | null {
  const {t} = useTranslation('shell');
  const chartId = useStore(menuChart);
  useStore(runtime.drawing.revision);
  const hideAll = useStore(runtime.drawing.hideAll);
  const store = chartId ? runtime.drawing.stores.get(chartId) : undefined;
  if (!chartId || !store) return null;
  const count = store.get().drawings.length;
  return (
    <div
      role="group"
      aria-label={t('Drawings')}
      data-testid="drawing-context-menu"
    >
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        disabled={count === 0}
        data-testid="context-remove-drawings"
        onClick={() => {
          const removed = removeAllDrawings(store);
          runtime.drawing.controllers.get(chartId)?.select(null);
          runtime.drawing.revision.update(n => n + 1);
          runtime.notifier.notify(
            t(
              removed.length === 1
                ? 'Removed {{count}} drawing. Undo brings them back.'
                : 'Removed {{count}} drawings. Undo brings them back.',
              {count: removed.length}
            ),
            'info'
          );
          closeMenu();
        }}
      >
        {t('Remove drawings')}
        {count > 0 ? ` (${count})` : ''}
      </button>
      <button
        type="button"
        role="menuitemcheckbox"
        aria-checked={hideAll}
        className="j-menu__item"
        onClick={() => {
          runtime.drawing.hideAll.update(on => !on);
          closeMenu();
        }}
      >
        {t('Hide all drawings')}
      </button>
    </div>
  );
}
