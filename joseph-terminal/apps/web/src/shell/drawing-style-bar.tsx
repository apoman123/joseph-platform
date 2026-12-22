/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Floating style editor for the drawings selected on a chart.
 *
 * One drawing: color, width, dash, second colour, extend / stats / price
 * label toggles, the inline price of horizontal lines and rays (↑/↓ step a
 * tick), text, tool inputs (for example anchored VWAP bands), the star
 * that makes this look the default for new drawings of the tool, the
 * template menu, visibility on intervals, settings, lock, visibility,
 * z-order and delete. Several drawings: their count, one colour for all,
 * lock and delete. Every change is one undoable drawing-store command.
 *
 * The editor is a labelled `role="toolbar"` of native controls; swatches
 * and toggles report their state through `aria-pressed`. Text edits apply
 * on blur or Enter. A locked drawing disables its style controls.
 */

'use client';
import {
  type CalendarId,
  TIMEFRAME_MS,
  type DrawingDocument,
  type DrawingStyle,
} from '@joseph/contracts';
import {
  applyDrawingLook,
  readInput,
  reorderDrawing,
  restyleDrawing,
  restyleDrawings,
  retextDrawing,
  setDrawingFlags,
  setDrawingInputs,
  setDrawingsFlags,
  showsEveryInterval,
  describeIntervals,
  type DrawingStore,
  type ToolInput,
  type ZOrderMove,
} from '@joseph/drawing-core';
import {lookOfDrawing} from '@joseph/terminal-shell';
import {
  ArrowDownToLine,
  ArrowUpToLine,
  Eye,
  EyeOff,
  LayoutTemplate,
  Lock,
  LockOpen,
  Settings,
  SlidersHorizontal,
  Star,
  Trash2,
} from 'lucide-react';
import {useEffect, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {sessionBreakTimeZone} from './chart-pane-hooks';
import {
  DrawingSettings,
  PriceField,
  type DrawingSettingsTab,
} from './drawing-settings';
import {optionsFor, readOptions, withOptions} from './drawing-options';
import {selectedIdsOn} from './drawing-session';
import {DrawingTemplateMenu} from './drawing-templates-menu';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {ReferenceSettings} from './reference-settings';

/** Preset swatches (course magenta first; user-authored marks). */
export const SWATCHES: readonly string[] = [
  '#e66fd2',
  '#3cc79a',
  '#f0645a',
  '#f2b544',
  '#5ab0f0',
  '#b49cff',
  '#e8eef2',
];

/**
 * Returns the translucent fill for a stroke color (alpha 0x26, about 15%).
 * @param color Stroke color as `#rrggbb`; an alpha suffix is dropped.
 * @return Fill color as `#rrggbbaa`.
 */
export function fillFor(color: string): string {
  return `${color.slice(0, 7)}26`;
}

/** Style bar props. */
interface StyleBarProps {
  /** Chart id hosting the drawing. */
  chartId: string;
}

/**
 * Renders colour swatches and a custom colour picker.
 * @param props Current colour, lock and callback.
 * @return Swatch group.
 */
function Swatches({
  color,
  disabled,
  onPick,
}: {
  color: string;
  disabled: boolean;
  onPick: (color: string) => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <div className="style-bar__swatches" role="group" aria-label={t('Color')}>
      {SWATCHES.map(swatch => (
        <button
          key={swatch}
          type="button"
          className="style-bar__swatch"
          style={{background: swatch}}
          aria-label={t('Color {{swatch}}', {swatch})}
          aria-pressed={color.toLowerCase() === swatch}
          disabled={disabled}
          onClick={() => void onPick(swatch)}
        />
      ))}
      <label className="style-bar__custom" title={t('Custom color')}>
        <span className="sr-only">{t('Custom color')}</span>
        <input
          type="color"
          value={color.slice(0, 7)}
          disabled={disabled}
          onChange={event => void onPick(event.target.value)}
        />
      </label>
    </div>
  );
}

/**
 * Renders the bar for several selected drawings: their count, one colour
 * for all, lock and delete, each one undo entry.
 * @param props Runtime, chart, store and selected ids.
 * @return Toolbar.
 */
function GroupBar({
  runtime,
  chartId,
  store,
  ids,
}: {
  runtime: TerminalRuntime;
  chartId: string;
  store: DrawingStore;
  ids: readonly string[];
}): ReactElement {
  const {t} = useTranslation('shell');
  const docs = ids
    .map(id => store.find(id))
    .filter((doc): doc is DrawingDocument => doc !== undefined);
  const allLocked = docs.length > 0 && docs.every(doc => doc.locked);
  const bump = () => void runtime.drawing.revision.update(n => n + 1);
  return (
    <div
      className="style-bar"
      role="toolbar"
      aria-label={t('Style of {{count}} drawings', {count: docs.length})}
      data-testid="drawing-group-bar"
      onPointerDown={event => void event.stopPropagation()}
    >
      <span className="style-bar__name" data-testid="drawing-group-count">
        {t('{{count}} drawings', {count: docs.length})}
      </span>
      <Swatches
        color={docs.at(-1)?.style.color ?? SWATCHES[0] ?? '#e66fd2'}
        disabled={allLocked}
        onPick={color => {
          restyleDrawings(store, ids, {color}, Date.now());
          bump();
        }}
      />
      <span className="style-bar__sep" aria-hidden="true" />
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={allLocked ? t('Unlock drawings') : t('Lock drawings')}
        aria-pressed={allLocked}
        data-testid="group-lock"
        onClick={() => {
          setDrawingsFlags(store, ids, {locked: !allLocked}, Date.now());
          bump();
        }}
      >
        {allLocked ? (
          <Lock size={14} aria-hidden="true" />
        ) : (
          <LockOpen size={14} aria-hidden="true" />
        )}
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Delete drawings')}
        data-testid="group-delete"
        disabled={allLocked || runtime.drawing.lockAll.get()}
        onClick={() => {
          const removed = store.removeMany(ids);
          const controller = runtime.drawing.controllers.get(chartId);
          controller?.setSelection(ids.filter(id => !removed.includes(id)));
          bump();
        }}
      >
        <Trash2 size={14} aria-hidden="true" />
      </button>
    </div>
  );
}

/**
 * Renders the floating style editor of the drawings selected on this
 * chart.
 * @param props Props.
 * @return Toolbar, or null without a selection on this chart.
 */
export function DrawingStyleBar({chartId}: StyleBarProps): ReactElement | null {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const selection = useStore(runtime.drawing.selection);
  useStore(runtime.drawing.revision);
  const lockAll = useStore(runtime.drawing.lockAll);
  const calendars = useStore(runtime.chartCalendars);
  const store: DrawingStore | undefined = runtime.drawing.stores.get(chartId);
  const ids = selectedIdsOn(selection, chartId);
  const doc: DrawingDocument | undefined =
    ids.length === 1 && selection
      ? store?.find(selection.drawingId)
      : undefined;
  const [text, setText] = useState(doc?.text ?? '');
  const [price, setPrice] = useState(doc?.anchors[0]?.price ?? '');
  const [settings, setSettings] = useState<DrawingSettingsTab | null>(null);
  const [advanced, setAdvanced] = useState(false);
  const [templates, setTemplates] = useState(false);
  useEffect(() => {
    setSettings(null);
    setAdvanced(false);
    setTemplates(false);
  }, [doc?.drawing_id]);
  useEffect(() => void setText(doc?.text ?? ''), [doc?.drawing_id, doc?.text]);
  useEffect(
    () => void setPrice(doc?.anchors[0]?.price ?? ''),
    [doc?.drawing_id, doc?.anchors]
  );
  if (!store) return null;
  if (ids.length > 1) {
    return (
      <GroupBar runtime={runtime} chartId={chartId} store={store} ids={ids} />
    );
  }
  if (!doc) return null;
  const tool = runtime.tools.get(doc.tool_id);
  const controller = runtime.drawing.controllers.get(chartId);
  // Without a mounted chart (a pane being rebuilt) the chart state stands in.
  const timeframeOfChart =
    runtime.workspace.get().charts.find(chart => chart.chart_id === chartId)
      ?.timeframe ?? '1m';
  const context = controller?.chartContext() ?? {
    timeframe: timeframeOfChart,
    tickSize: null,
    barTimes: [],
    durationMs: TIMEFRAME_MS[timeframeOfChart],
  };
  const tickSize = context?.tickSize ?? null;
  const now = () => Date.now();
  const bump = () => void runtime.drawing.revision.update(n => n + 1);
  const refused = (what: string) =>
    void runtime.notifier.notify(
      what === 'inputs'
        ? t('Unlock the drawing to change its inputs.')
        : what === 'price'
          ? t('Unlock the drawing to change its price.')
          : t('Unlock the drawing to change its style.'),
      'warning'
    );
  const restyle = (patch: Partial<DrawingStyle>) => {
    if (!restyleDrawing(store, doc.drawing_id, patch, now())) refused('style');
    bump();
  };
  const setOption = (patch: Parameters<typeof withOptions>[1]) => {
    const changed = store.update(
      doc.drawing_id,
      current => ({...withOptions(current, patch), updated_at_ms: now()}),
      'Change drawing style'
    );
    if (!changed) refused('style');
    bump();
  };
  const setInput = (input: ToolInput, value: string | boolean) => {
    if (!setDrawingInputs(store, doc.drawing_id, {[input.key]: value}, now())) {
      refused('inputs');
    }
    bump();
  };
  const movePrice = (next: string) => {
    const anchors = doc.anchors.map((anchor, i) =>
      i === 0 ? {...anchor, price: next} : anchor
    );
    if (next === doc.anchors[0]?.price) return;
    if (
      !store.update(
        doc.drawing_id,
        current => ({...current, anchors, updated_at_ms: now()}),
        'Move drawing'
      )
    ) {
      refused('price');
    }
    bump();
  };
  const move = (direction: ZOrderMove) => {
    reorderDrawing(store, doc.drawing_id, direction, now());
    bump();
  };
  const style = doc.style;
  const options = optionsFor(doc.tool_id);
  const values = readOptions(doc);
  const hasFill = Boolean(style.fill_color);
  const fillTracks =
    hasFill &&
    (!options.secondColor ||
      style.fill_color?.toLowerCase() === fillFor(style.color).toLowerCase());
  const locked = doc.locked || lockAll;
  const name = tool?.manifest.displayName ?? t('Unsupported drawing');
  const restricted = !showsEveryInterval(doc.intervals);
  const isDefault =
    JSON.stringify(runtime.drawing.templates.defaultFor(doc.tool_id)) ===
    JSON.stringify(lookOfDrawing(doc, false));
  const calendarId: CalendarId | undefined = calendars[chartId];
  const timeZone = calendarId ? sessionBreakTimeZone(calendarId) : 'UTC';
  return (
    <div
      className="style-bar"
      role="toolbar"
      aria-label={t('Style of {{name}}', {name})}
      data-testid="drawing-style-bar"
      onPointerDown={event => void event.stopPropagation()}
    >
      {settings && (
        <DrawingSettings
          key={doc.drawing_id}
          doc={doc}
          store={store}
          toolName={name}
          initialTab={settings}
          timeframe={context.timeframe}
          timeZone={timeZone}
          tickSize={tickSize}
          barTimes={context.barTimes}
          durationMs={context.durationMs || TIMEFRAME_MS[context.timeframe]}
          onChange={bump}
          onClose={() => void setSettings(null)}
        />
      )}
      {advanced && (
        <ReferenceSettings
          key={doc.drawing_id}
          doc={doc}
          store={store}
          onClose={() => void setAdvanced(false)}
          onChange={bump}
        />
      )}
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Drawing settings')}
        title={t('Drawing settings')}
        data-testid="drawing-settings"
        onClick={() => void setSettings('Style')}
      >
        <Settings size={14} aria-hidden="true" />
      </button>
      {doc.tool_id.startsWith('reference.') && (
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
          aria-label={t('Advanced drawing settings')}
          title={t('Advanced settings (tables, images, every tool property)')}
          disabled={locked}
          onClick={() => void setAdvanced(true)}
        >
          <SlidersHorizontal size={14} aria-hidden="true" />
        </button>
      )}
      <span className="style-bar__name">{name}</span>
      <Swatches
        color={style.color}
        disabled={locked}
        onPick={color =>
          // A fill derived from the line colour follows it; a second
          // colour the user picked stays.
          void restyle(
            fillTracks ? {color, fill_color: fillFor(color)} : {color}
          )
        }
      />
      {options.secondColor && (
        <label className="style-bar__custom" title={t('Second colour (fill)')}>
          <span className="sr-only">{t('Second colour')}</span>
          <input
            type="color"
            aria-label={t('Second colour')}
            value={values.secondColor ?? style.color.slice(0, 7)}
            disabled={locked}
            onChange={event =>
              void setOption({secondColor: event.target.value})
            }
          />
        </label>
      )}
      <label className="style-bar__field">
        <span className="sr-only">{t('Line width')}</span>
        <select
          className="j-select"
          aria-label={t('Line width')}
          value={style.line_width}
          disabled={locked}
          onChange={event =>
            void restyle({line_width: Number(event.target.value)})
          }
        >
          {[1, 2, 3, 4, 6, 8, 12, 20, 32, 50].map(width => (
            <option key={width} value={width}>
              {width}px
            </option>
          ))}
        </select>
      </label>
      <label className="style-bar__field">
        <span className="sr-only">{t('Line style')}</span>
        <select
          className="j-select"
          aria-label={t('Line style')}
          value={style.line_style}
          disabled={locked}
          // The options below are exactly the line styles.
          onChange={event =>
            void restyle({
              line_style: event.target.value as DrawingStyle['line_style'],
            })
          }
        >
          <option value="solid">{t('Solid')}</option>
          <option value="dashed">{t('Dashed')}</option>
          <option value="dotted">{t('Dotted')}</option>
        </select>
      </label>
      {options.inlinePrice && (
        <PriceField
          label={t('Price')}
          value={price}
          tickSize={tickSize}
          disabled={locked}
          testId="drawing-inline-price"
          onChange={setPrice}
          onCommit={next => {
            if (/^-?\d+(\.\d+)?$/.test(next.trim())) movePrice(next.trim());
            else setPrice(doc.anchors[0]?.price ?? '');
          }}
        />
      )}
      {tool?.inputs && tool.inputs.length > 0 && (
        <span
          className="style-bar__inputs"
          role="group"
          aria-label={t('Inputs')}
          data-testid="drawing-inputs"
        >
          {tool.inputs.map(input =>
            input.kind === 'boolean' ? (
              <label key={input.key} className="j-check">
                <input
                  type="checkbox"
                  checked={readInput(doc, input) === true}
                  disabled={locked}
                  onChange={event => void setInput(input, event.target.checked)}
                />
                {input.label}
              </label>
            ) : (
              <label key={input.key} className="style-bar__field">
                <span className="style-bar__label">{input.label}</span>
                <select
                  className="j-select"
                  aria-label={input.label}
                  value={String(readInput(doc, input))}
                  disabled={locked}
                  onChange={event => void setInput(input, event.target.value)}
                >
                  {input.choices.map(choice => (
                    <option key={choice.value} value={choice.value}>
                      {choice.label}
                    </option>
                  ))}
                </select>
              </label>
            )
          )}
        </span>
      )}
      {options.secondColor && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={values.secondColor !== null}
            disabled={locked}
            onChange={event =>
              void setOption({
                secondColor: event.target.checked
                  ? style.color.slice(0, 7)
                  : null,
              })
            }
          />
          {t('Fill')}
        </label>
      )}
      {!options.secondColor && style.fill_color !== undefined && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={hasFill}
            disabled={locked}
            onChange={event =>
              void restyle({
                fill_color: event.target.checked ? fillFor(style.color) : null,
              })
            }
          />
          {t('Fill')}
        </label>
      )}
      {(options.extend || style.extend_left !== undefined) && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={values.extendLeft}
            disabled={locked}
            onChange={event =>
              void setOption({extendLeft: event.target.checked})
            }
          />
          {t('Extend left')}
        </label>
      )}
      {(options.extend || style.extend_right !== undefined) && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={values.extendRight}
            disabled={locked}
            onChange={event =>
              void setOption({extendRight: event.target.checked})
            }
          />
          {t('Extend right')}
        </label>
      )}
      {options.stats && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={values.stats}
            disabled={locked}
            data-testid="drawing-stats"
            onChange={event => void setOption({stats: event.target.checked})}
          />
          {options.position ? t('Always show stats') : t('Stats')}
        </label>
      )}
      {options.priceLabels && (
        <label className="j-check">
          <input
            type="checkbox"
            checked={values.priceLabels}
            disabled={locked}
            onChange={event =>
              void setOption({priceLabels: event.target.checked})
            }
          />
          {t('Price labels')}
        </label>
      )}
      {options.text && (
        <input
          className="j-input style-bar__text"
          aria-label={t('Drawing text')}
          value={text}
          maxLength={2000}
          disabled={locked}
          onChange={event => void setText(event.target.value)}
          onBlur={() => {
            if (text !== (doc.text ?? '')) {
              retextDrawing(store, doc.drawing_id, text, now());
              bump();
            }
          }}
          onKeyDown={event => {
            if (event.key === 'Enter') {
              // Blurring commits the text (see `onBlur`).
              event.currentTarget.blur();
            }
          }}
        />
      )}
      <span className="style-bar__sep" aria-hidden="true" />
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Use for new drawings')}
        title={t('Use this look for new {{name}} drawings', {
          name: name.toLowerCase(),
        })}
        aria-pressed={isDefault}
        data-testid="drawing-default-star"
        onClick={() => {
          runtime.drawing.templates.setDefault(
            doc.tool_id,
            lookOfDrawing(doc, false)
          );
          runtime.notifier.notify(
            t('New {{name}} drawings use this look.', {
              name: name.toLowerCase(),
            }),
            'info'
          );
          bump();
        }}
      >
        <Star
          size={14}
          aria-hidden="true"
          fill={isDefault ? 'currentColor' : 'none'}
        />
      </button>
      <div className="style-bar__templates">
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
          aria-label={t('Templates')}
          title={t('Templates')}
          aria-haspopup="menu"
          aria-expanded={templates}
          data-testid="drawing-templates"
          onClick={() => void setTemplates(open => !open)}
        >
          <LayoutTemplate size={14} aria-hidden="true" />
        </button>
        {templates && tool && (
          <DrawingTemplateMenu
            runtime={runtime}
            doc={doc}
            tool={tool}
            locked={locked}
            onApply={look => {
              if (
                applyDrawingLook(store, [doc.drawing_id], look, now())
                  .length === 0
              ) {
                refused('style');
              }
              bump();
            }}
            onClose={() => void setTemplates(false)}
          />
        )}
      </div>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Visibility on intervals')}
        title={t('Visibility on intervals: {{summary}}', {
          summary: describeIntervals(doc.intervals),
        })}
        aria-pressed={restricted}
        data-testid="drawing-visibility"
        onClick={() => void setSettings('Visibility')}
      >
        <Eye size={14} aria-hidden="true" />
      </button>
      <span className="style-bar__sep" aria-hidden="true" />
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Bring to front')}
        title={t('Bring to front')}
        onClick={() => void move('front')}
      >
        <ArrowUpToLine size={14} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Send to back')}
        title={t('Send to back')}
        onClick={() => void move('back')}
      >
        <ArrowDownToLine size={14} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={doc.locked ? t('Unlock drawing') : t('Lock drawing')}
        aria-pressed={doc.locked}
        data-testid="style-lock"
        onClick={() => {
          setDrawingFlags(store, doc.drawing_id, {locked: !doc.locked}, now());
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
        aria-label={t('Hide drawing')}
        onClick={() => {
          setDrawingFlags(store, doc.drawing_id, {visible: false}, now());
          runtime.drawing.selection.set(null);
          bump();
        }}
      >
        <EyeOff size={14} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
        aria-label={t('Delete drawing')}
        disabled={locked}
        onClick={() => {
          if (store.remove(doc.drawing_id)) {
            controller?.select(null);
            runtime.drawing.selection.set(null);
          }
          bump();
        }}
      >
        <Trash2 size={14} aria-hidden="true" />
      </button>
    </div>
  );
}
