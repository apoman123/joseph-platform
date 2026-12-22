/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Object list: every drawing on the active chart's
 * instrument, top of the z order first, with select, show/hide, lock,
 * reorder and delete. All edits are undoable drawing commands.
 */

'use client';
import type {DrawingDocument} from '@joseph/contracts';
import {
  appliesToTimeframe,
  describeIntervals,
  reorderDrawing,
  setDrawingFlags,
  type DrawingStore,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';
import {
  ChevronDown,
  ChevronUp,
  Eye,
  EyeOff,
  Lock,
  LockOpen,
  Trash2,
} from 'lucide-react';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../../composition/runtime';
import {selectedIdsOn} from '../../shell/drawing-session';
import {Icon} from '../../shell/icons';
import {useStore} from '../../shell/react-bindings';

/** Props of the object list. */
export interface ObjectsPanelProps {
  /** Runtime (shell-owned feature). */
  runtime: TerminalRuntime;
}

/**
 * Describes a drawing for the list. Engine-backed drawings (anchored VWAP,
 * the volume-weighted average price, and the regression channel) summarize
 * their engine values or say why none are drawn.
 * @param runtime Runtime.
 * @param doc Drawing.
 * @param chartId Chart hosting the drawing (defaults to the active chart).
 * @return Tool name and detail; the detail is the drawing's own text when
 *     set. A drawing of an unregistered tool is named unsupported.
 */
export function describeDrawing(
  runtime: TerminalRuntime,
  doc: DrawingDocument,
  chartId: string = runtime.selection.get().chartId
): {name: string; detail: string} {
  const tool = runtime.tools.get(doc.tool_id);
  if (!tool) {
    return {
      name: translate('Unsupported ({{tool}})', 'shell', {
        tool: doc.tool_id,
      }),
      detail: translate('Kept until the tool returns', 'shell'),
    };
  }
  const series =
    runtime.drawing.series.get(chartId)?.get(doc.drawing_id) ?? null;
  const detail = doc.text?.trim()
    ? doc.text.trim()
    : (tool.describe?.(doc, {series, tickSize: null}) ??
      translate('{{count}} anchors', 'shell', {
        count: doc.anchors.length,
      }));
  return {name: tool.manifest.displayName, detail};
}

/**
 * Renders the object list of the active chart's instrument.
 * @param props Runtime.
 * @return Panel.
 */
export function ObjectsPanel({runtime}: ObjectsPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  const selection = useStore(runtime.selection);
  const selected = useStore(runtime.drawing.selection);
  // Subscribed only to re-render when drawings change; the drawings
  // themselves are read from the store below.
  useStore(runtime.drawing.revision);
  const store: DrawingStore | undefined = runtime.drawing.stores.get(
    selection.chartId
  );
  // The store keeps the z order bottom first; the list shows the top first.
  const drawings = [...(store?.get().drawings ?? [])]
    .filter(doc => doc.instrument_id === selection.instrumentId)
    .reverse();
  const bump = () => void runtime.drawing.revision.update(n => n + 1);
  const now = () => Date.now();
  const hideAll = useStore(runtime.drawing.hideAll);
  const controller = runtime.drawing.controllers.get(selection.chartId);
  const timeframe = controller?.chartContext().timeframe;
  const selectedIds = selectedIdsOn(selected, selection.chartId);
  const select = (doc: DrawingDocument, add: boolean) => {
    if (add && controller) {
      // Ctrl/Cmd + click adds to (or removes from) the selection.
      controller.toggleSelection(doc.drawing_id);
      return;
    }
    controller?.select(doc.drawing_id);
    runtime.drawing.selection.set({
      chartId: selection.chartId,
      drawingId: doc.drawing_id,
    });
  };
  return (
    <section className="j-panel" aria-label={t('Drawing objects')}>
      <header className="j-panel__header">
        <h2>{t('Objects')}</h2>
        <span className="j-muted objects__count">{drawings.length}</span>
      </header>
      <div className="j-panel__body">
        {!store || drawings.length === 0 ? (
          <div className="j-empty">
            <strong>{t('No drawings on this chart')}</strong>
            <p>
              {t(
                'Drawings you add to {{instrument}} appear here, top of the stack first.',
                {instrument: selection.instrumentId}
              )}
            </p>
          </div>
        ) : (
          <ul className="objects" aria-label={t('Drawings, top first')}>
            {drawings.map((doc, index) => {
              const {name, detail} = describeDrawing(
                runtime,
                doc,
                selection.chartId
              );
              const isSelected = selectedIds.includes(doc.drawing_id);
              const tool = runtime.tools.get(doc.tool_id);
              // Drawings this chart does not show (off its interval, or
              // every drawing in the hide-all mode) are dimmed.
              const dimmed =
                hideAll ||
                (timeframe !== undefined &&
                  !appliesToTimeframe(doc, timeframe));
              return (
                <li
                  key={doc.drawing_id}
                  className={`objects__row${dimmed ? ' objects__row--dim' : ''}`}
                  aria-current={isSelected ? 'true' : undefined}
                  data-testid={`object-${doc.tool_id}`}
                  data-dimmed={dimmed ? 'true' : undefined}
                  title={
                    dimmed
                      ? hideAll
                        ? t('All drawings are hidden')
                        : t('Not shown on {{timeframe}}: {{intervals}}', {
                            timeframe: timeframe ?? t('this interval'),
                            intervals: describeIntervals(doc.intervals),
                          })
                      : undefined
                  }
                >
                  <button
                    type="button"
                    className="objects__select"
                    onClick={event =>
                      void select(doc, event.ctrlKey || event.metaKey)
                    }
                  >
                    <span
                      className="objects__swatch"
                      style={{background: doc.style.color}}
                      aria-hidden="true"
                    />
                    <Icon name={tool?.manifest.icon} size={14} />
                    <span className="objects__name">{name}</span>
                    <span
                      className="objects__detail j-muted"
                      title={detail}
                      data-testid="object-detail"
                    >
                      {detail}
                    </span>
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Move {{name}} up', {name})}
                    disabled={index === 0}
                    onClick={() => {
                      reorderDrawing(store, doc.drawing_id, 'forward', now());
                      bump();
                    }}
                  >
                    <ChevronUp size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Move {{name}} down', {name})}
                    disabled={index === drawings.length - 1}
                    onClick={() => {
                      reorderDrawing(store, doc.drawing_id, 'backward', now());
                      bump();
                    }}
                  >
                    <ChevronDown size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={
                      doc.visible
                        ? t('Hide {{name}}', {name})
                        : t('Show {{name}}', {name})
                    }
                    aria-pressed={!doc.visible}
                    onClick={() => {
                      setDrawingFlags(
                        store,
                        doc.drawing_id,
                        {visible: !doc.visible},
                        now()
                      );
                      bump();
                    }}
                  >
                    {doc.visible ? (
                      <Eye size={14} aria-hidden="true" />
                    ) : (
                      <EyeOff size={14} aria-hidden="true" />
                    )}
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={
                      doc.locked
                        ? t('Unlock {{name}}', {name})
                        : t('Lock {{name}}', {name})
                    }
                    aria-pressed={doc.locked}
                    onClick={() => {
                      setDrawingFlags(
                        store,
                        doc.drawing_id,
                        {locked: !doc.locked},
                        now()
                      );
                      bump();
                    }}
                  >
                    {doc.locked ? (
                      <Lock size={14} aria-hidden="true" />
                    ) : (
                      <LockOpen size={14} aria-hidden="true" />
                    )}
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Delete {{name}}', {name})}
                    disabled={doc.locked}
                    onClick={() => {
                      if (store.remove(doc.drawing_id) && isSelected) {
                        runtime.drawing.selection.set(null);
                      }
                      bump();
                    }}
                  >
                    <Trash2 size={14} aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
        )}
        <p className="objects__hint j-muted">
          {t('Changes here can be undone with Ctrl + Z.')}
        </p>
      </div>
    </section>
  );
}
