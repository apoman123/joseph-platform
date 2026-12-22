/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Object tree: the active chart's indicators (show or hide,
 * settings, order, remove) above its drawings (the drawing feature's object
 * list), in one side panel. The legend's "N more" row and its row menus
 * open it.
 */

'use client';
import {activeChart} from '@joseph/terminal-shell';
import {
  ChevronDown,
  ChevronUp,
  Eye,
  EyeOff,
  Settings2,
  Trash2,
} from 'lucide-react';
import {createElement, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {ObjectsPanel} from '../features/drawing/objects-panel';
import {shellManifest} from '../features/shell/manifest';
import {OBJECT_TREE_PANEL, openObjectTree} from './python-studies';
import {useStore, type WebFeature} from './react-bindings';
import {studyName, useStudyCatalog} from './study-catalog';

/**
 * Renders the object tree of the active chart.
 * @param props Runtime.
 * @return Panel.
 */
export function ObjectTree({
  runtime,
}: {
  runtime: TerminalRuntime;
}): ReactElement {
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const catalog = useStudyCatalog();
  const chart = activeChart(workspace);
  const chartId = chart.chart_id;
  return (
    <section
      className="j-panel object-tree"
      aria-label={t('Object tree')}
      data-testid="object-tree"
    >
      <header className="j-panel__header">
        <h2>{t('Indicators')}</h2>
        <span className="j-muted objects__count">{chart.studies.length}</span>
      </header>
      <div className="j-panel__body">
        {chart.studies.length === 0 ? (
          <p className="j-muted">{t('No indicators on this chart.')}</p>
        ) : (
          <ul className="objects" aria-label={t('Indicators, legend order')}>
            {chart.studies.map((study, index) => {
              const name = studyName(catalog, study);
              return (
                <li
                  key={study.study_id}
                  className="objects__row"
                  data-testid={`tree-study-${study.study_id}`}
                >
                  <span className="objects__name">{name}</span>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Move {{name}} up', {name})}
                    disabled={index === 0}
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'moveStudy',
                        chartId,
                        studyId: study.study_id,
                        offset: -1,
                      })
                    }
                  >
                    <ChevronUp size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Move {{name}} down', {name})}
                    disabled={index === chart.studies.length - 1}
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'moveStudy',
                        chartId,
                        studyId: study.study_id,
                        offset: 1,
                      })
                    }
                  >
                    <ChevronDown size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={
                      study.visible
                        ? t('Hide {{name}}', {name})
                        : t('Show {{name}}', {name})
                    }
                    aria-pressed={!study.visible}
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'updateStudy',
                        chartId,
                        studyId: study.study_id,
                        patch: {visible: !study.visible},
                      })
                    }
                  >
                    {study.visible ? (
                      <Eye size={14} aria-hidden="true" />
                    ) : (
                      <EyeOff size={14} aria-hidden="true" />
                    )}
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('{{name}} settings', {name})}
                    onClick={() =>
                      void runtime.indicatorSettings.set({
                        chartId,
                        studyId: study.study_id,
                      })
                    }
                  >
                    <Settings2 size={14} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                    aria-label={t('Remove {{name}}', {name})}
                    onClick={() =>
                      void runtime.dispatch({
                        type: 'removeStudy',
                        chartId,
                        studyId: study.study_id,
                      })
                    }
                  >
                    <Trash2 size={14} aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <ObjectsPanel runtime={runtime} />
    </section>
  );
}

/**
 * Creates the object tree feature: its side panel and command.
 * @param runtime Runtime.
 * @return Feature.
 */
export function objectTreeFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      OBJECT_TREE_PANEL,
      'Object tree',
      'Indicators and drawings of the active chart in one list.',
      {uiSlots: ['side-panel']}
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'chart.objectTree',
        title: 'Open the object tree',
        run: () => void openObjectTree(runtime),
      });
      return ctx.slots.contribute('side-panel', {
        id: OBJECT_TREE_PANEL,
        title: 'Object tree',
        order: 39,
        icon: 'list',
        view: () => createElement(ObjectTree, {runtime}),
      });
    },
  };
}
