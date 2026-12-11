/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Settings dialog of one chart study, in three tabs:
 *
 * - Inputs: generated from the script's declared inputs, a section per
 *   input group. Owned scripts whose version declares its inputs
 *   (imported scripts) use those declarations; other owned scripts edit
 *   the inputs their version stores.
 * - Style: the script's Style inputs, then every plot (visibility, color,
 *   width, plot type, line style), level (visibility, value, color, line
 *   style) and fill (visibility, color, opacity) of its last result, and
 *   the outputs: precision, labels on the price scale and what the status
 *   line shows.
 * - Visibility: the chart intervals the study shows on.
 *
 * Changes are previewed on the chart as they are made; Save keeps them,
 * Cancel restores the settings the dialog opened with. Both change this
 * chart's study only.
 */

'use client';
import type {
  CatalogInput,
  InputSpec,
  ScriptVersion,
  StudyFillStyle,
  StudyIntervalRange,
  StudyIntervals,
  StudyLevelStyle,
  StudyPlotStyle,
  StudyStyle,
} from '@joseph/contracts';
import {
  INTERVAL_LIMITS,
  INTERVAL_UNITS,
  allIntervals,
  defaultStudyStyle,
  type IntervalUnit,
  type StudyState,
} from '@joseph/terminal-shell';
import {X} from 'lucide-react';
import {useEffect, useMemo, useRef, useState, type ReactElement} from 'react';
import {pythonState} from './python-state';
import {studyKey} from './python-studies';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {catalogEntry, studyName, useStudyCatalog} from './study-catalog';
import {
  LINE_STYLES,
  PLOT_TYPES,
  PLOT_TYPE_LABELS,
  hasPlotType,
  stylePlots,
} from './study-look';

/** Hex colors the color inputs accept. */
const HEX = /^#[0-9a-fA-F]{6}$/;

/** One editable input. */
export interface StudyField {
  /** Input name. */
  name: string;
  /** Declared input, or a generic one for owned scripts. */
  spec: CatalogInput;
}

/**
 * Builds the form fields of a study.
 * @param inputs Declared inputs (catalog), or null for owned scripts.
 * @param saved Saved input values (owned scripts list theirs here).
 * @return Fields in declaration order.
 */
export function studyFields(
  inputs: Readonly<Record<string, CatalogInput | undefined>> | null,
  saved: Readonly<Record<string, unknown>>
): StudyField[] {
  if (inputs) {
    return Object.entries(inputs).flatMap(([name, spec]) =>
      spec ? [{name, spec}] : []
    );
  }
  return Object.entries(saved).map(([name, value]) => ({
    name,
    spec: {
      default: value,
      title: '',
      minimum: null,
      maximum: null,
      options: null,
      step: null,
      group: '',
      tooltip: '',
    },
  }));
}

/**
 * Completes the declared inputs of an owned script version into the shape
 * catalog scripts declare theirs in.
 * @param inputs Declared inputs of the version, or undefined.
 * @return Inputs in declaration order, or null when the version declares
 *     none (its stored inputs are edited instead).
 */
export function declaredInputs(
  inputs: Readonly<Record<string, InputSpec | undefined>> | undefined
): Record<string, CatalogInput> | null {
  if (!inputs || Object.keys(inputs).length === 0) return null;
  return Object.fromEntries(
    Object.entries(inputs).flatMap(([name, spec]) =>
      spec
        ? [
            [
              name,
              {
                default: spec.default,
                title: spec.title ?? '',
                minimum: spec.minimum ?? null,
                maximum: spec.maximum ?? null,
                options: spec.options ?? null,
                step: spec.step ?? null,
                group: spec.group ?? '',
                tooltip: spec.tooltip ?? '',
              },
            ],
          ]
        : []
    )
  );
}

/**
 * Validates edited values against their declarations.
 * @param fields Form fields.
 * @param values Edited values.
 * @return Inputs that differ from the defaults, or per-field errors.
 */
export function collectInputs(
  fields: readonly StudyField[],
  values: Readonly<Record<string, unknown>>
):
  | {ok: true; inputs: Record<string, unknown>}
  | {ok: false; errors: Record<string, string>} {
  const inputs: Record<string, unknown> = {};
  const errors: Record<string, string> = {};
  for (const {name, spec} of fields) {
    let value = values[name];
    if (typeof spec.default === 'number') {
      const number = Number(value);
      if (String(value ?? '').trim() === '' || !Number.isFinite(number)) {
        errors[name] = 'Enter a number';
        continue;
      }
      if (spec.minimum !== null && number < spec.minimum) {
        errors[name] = `At least ${spec.minimum}`;
        continue;
      }
      if (spec.maximum !== null && number > spec.maximum) {
        errors[name] = `At most ${spec.maximum}`;
        continue;
      }
      value =
        Number.isInteger(spec.default) && spec.step === 1
          ? Math.round(number)
          : number;
    }
    if (
      typeof spec.default === 'string' &&
      spec.default.startsWith('#') &&
      !HEX.test(String(value))
    ) {
      errors[name] = 'Use a #rrggbb color';
      continue;
    }
    if (value !== spec.default) inputs[name] = value;
  }
  return Object.keys(errors).length ? {ok: false, errors} : {ok: true, inputs};
}

/**
 * Renders the settings dialog requested through `runtime.indicatorSettings`.
 * @return Dialog, or null while none is requested.
 */
export function IndicatorSettingsDialog(): ReactElement | null {
  const runtime = useRuntime();
  const request = useStore(runtime.indicatorSettings);
  const workspace = useStore(runtime.workspace);
  if (!request) return null;
  const study = workspace.charts
    .find(chart => chart.chart_id === request.chartId)
    ?.studies.find(item => item.study_id === request.studyId);
  if (!study) return null;
  return (
    <SettingsForm
      key={`${request.chartId}:${request.studyId}`}
      chartId={request.chartId}
      study={study}
    />
  );
}

/**
 * Finds the owned script version a study pins: from the loaded owned
 * catalog when it lists that version, otherwise read from the engine.
 * @param study Chart study.
 * @param candidate Whether the study may be an owned script (it is not a
 *     catalog script).
 * @return The version, or null for catalog studies, in DEMO mode, while
 *     loading or when it cannot be read (its stored inputs are edited then).
 */
function useOwnedVersion(
  study: StudyState,
  candidate: boolean
): ScriptVersion | null {
  const runtime = useRuntime();
  const python = pythonState(runtime);
  const owned = useStore(python.catalog);
  const listed =
    owned?.scripts.find(
      script =>
        script.script_id === study.script_id && script.version === study.version
    ) ?? null;
  const [fetched, setFetched] = useState<ScriptVersion | null>(null);
  const lookup = candidate && !listed && !runtime.config.demo;
  useEffect(() => {
    if (!lookup || study.version < 1) return;
    let alive = true;
    python.client.get(study.script_id, study.version).then(
      value => {
        if (alive) setFetched(value);
      },
      () => undefined
    );
    return () => {
      alive = false;
    };
  }, [lookup, python, study.script_id, study.version]);
  if (!candidate) return null;
  return (
    listed ??
    (fetched?.script_id === study.script_id && fetched.version === study.version
      ? fetched
      : null)
  );
}

/** Dialog tabs, in order. */
const TABS = [
  {id: 'inputs', title: 'Inputs'},
  {id: 'style', title: 'Style'},
  {id: 'visibility', title: 'Visibility'},
] as const;

/** One dialog tab. */
type Tab = (typeof TABS)[number]['id'];

/** Dialog labels of the interval units. */
const UNIT_LABELS: Readonly<Record<IntervalUnit, string>> = {
  seconds: 'Seconds',
  minutes: 'Minutes',
  hours: 'Hours',
  days: 'Days',
  weeks: 'Weeks',
  months: 'Months',
};

/** Settings of a study the dialog edits and Cancel restores. */
type Settings = Pick<StudyState, 'inputs' | 'colors' | 'style'>;

/**
 * Tells whether interval visibility shows a study everywhere, so it can be
 * stored as null.
 * @param intervals Edited intervals.
 * @return True when every unit is enabled over its whole range.
 */
function showsEverywhere(intervals: StudyIntervals): boolean {
  return INTERVAL_UNITS.every(unit => {
    const range = intervals[unit];
    return (
      range.enabled && range.from <= 1 && range.to >= INTERVAL_LIMITS[unit]
    );
  });
}

/**
 * Reads a script color as a `#rrggbb` color input value.
 * @param value Declared color, possibly with alpha.
 * @param fallback Color when the value is not a hex color.
 * @return Six-digit hex color.
 */
function hex6(value: unknown, fallback = '#5cb8e6'): string {
  return typeof value === 'string' && /^#[0-9a-fA-F]{6}/.test(value)
    ? value.slice(0, 7)
    : fallback;
}

/**
 * Renders the form of one study. Edits are previewed on the chart at once:
 * every change updates the study, Save keeps it and Cancel (also Escape,
 * the close button and a click outside) restores the settings the dialog
 * opened with.
 * @param props Chart id and study.
 * @return Modal dialog.
 */
function SettingsForm({
  chartId,
  study,
}: {
  chartId: string;
  study: StudyState;
}): ReactElement {
  const runtime = useRuntime();
  const catalog = useStudyCatalog();
  const python = pythonState(runtime);
  const results = useStore(python.results);
  const entry = catalogEntry(catalog, study);
  const version = useOwnedVersion(study, entry === undefined);
  const owned = useMemo(() => declaredInputs(version?.inputs), [version]);
  const original = useRef<Settings>(
    structuredClone({
      inputs: study.inputs,
      colors: study.colors,
      style: study.style,
    })
  );
  const saved = original.current.inputs as Record<string, unknown>;
  const fields = studyFields(entry?.inputs ?? owned, saved);
  const description = entry?.description || version?.description;
  const initial = () =>
    Object.fromEntries(
      fields.map(({name, spec}) => [name, saved[name] ?? spec.default])
    );
  const [tab, setTab] = useState<Tab>('inputs');
  const [values, setValues] = useState<Record<string, unknown>>(initial);
  const [colors, setColors] = useState<Record<string, string>>({
    ...(original.current.colors as Record<string, string>),
  });
  const [style, setStyle] = useState<StudyStyle>(
    structuredClone(original.current.style)
  );
  const [errors, setErrors] = useState<Record<string, string>>({});
  const dialog = useRef<HTMLDivElement>(null);
  const edited = useRef(false);
  const result = results[studyKey(chartId, study.study_id)];
  const plots = result ? stylePlots(result) : [];
  const visuals = result?.visuals ?? [];
  const levels = visuals.filter(visual => visual.kind === 'hline');
  const fills = visuals.filter(visual => visual.kind === 'fill');
  const name = studyName(catalog, study);
  /**
   * Updates the study on the chart.
   * @param patch Settings to apply.
   */
  const apply = (patch: Partial<Settings>) =>
    void runtime.dispatch({
      type: 'updateStudy',
      chartId,
      studyId: study.study_id,
      patch,
    });
  const cancel = () => {
    if (edited.current) apply(structuredClone(original.current));
    runtime.indicatorSettings.set(null);
  };
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;
  useEffect(() => {
    // Declared inputs arrive with the catalog after the first render.
    setValues(initial);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reinitializes only when the declarations arrive
  }, [entry, owned]);
  useEffect(() => {
    dialog.current
      ?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')
      ?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') cancelRef.current();
    };
    window.addEventListener('keydown', onKey);
    return () => void window.removeEventListener('keydown', onKey);
  }, []);
  // Live preview: valid inputs and every style change reach the chart.
  useEffect(() => {
    if (!edited.current) return;
    const collected = collectInputs(fields, values);
    apply({
      colors,
      style,
      ...(collected.ok ? {inputs: collected.inputs} : {}),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- previews the edited values only; `fields` and `apply` follow them
  }, [values, colors, style]);
  /**
   * Records an edit, so the preview and Cancel know the study changed.
   * @param change State update to run.
   */
  const edit = (change: () => void) => {
    edited.current = true;
    change();
  };
  const save = () => {
    const collected = collectInputs(fields, values);
    if (!collected.ok) {
      setErrors(collected.errors);
      setTab('inputs');
      return;
    }
    apply({inputs: collected.inputs, colors, style});
    runtime.notifier.notify(`${name} settings saved for this chart`, 'success');
    runtime.indicatorSettings.set(null);
  };
  const reset = () =>
    void edit(() => {
      setValues(
        Object.fromEntries(
          fields.map(({name: key, spec}) => [key, spec.default])
        )
      );
      setColors({});
      setStyle(defaultStudyStyle());
      setErrors({});
    });
  /**
   * Changes the overrides of one plot.
   * @param plot Plot name.
   * @param patch Fields to change.
   */
  const setPlot = (plot: string, patch: StudyPlotStyle) =>
    void edit(
      () =>
        void setStyle(s => ({
          ...s,
          plots: {...s.plots, [plot]: {...s.plots[plot], ...patch}},
        }))
    );
  /**
   * Changes the overrides of one level.
   * @param level Level name.
   * @param patch Fields to change.
   */
  const setLevel = (level: string, patch: StudyLevelStyle) =>
    void edit(
      () =>
        void setStyle(s => ({
          ...s,
          levels: {...s.levels, [level]: {...s.levels[level], ...patch}},
        }))
    );
  /**
   * Changes the overrides of one fill.
   * @param fill Fill id.
   * @param patch Fields to change.
   */
  const setFill = (fill: string, patch: StudyFillStyle) =>
    void edit(
      () =>
        void setStyle(s => ({
          ...s,
          fills: {...s.fills, [fill]: {...s.fills[fill], ...patch}},
        }))
    );
  /**
   * Changes the range of one interval unit.
   * @param unit Interval unit.
   * @param patch Fields to change.
   */
  const setInterval = (
    unit: IntervalUnit,
    patch: Partial<StudyIntervalRange>
  ) =>
    void edit(
      () =>
        void setStyle(s => {
          const intervals = structuredClone(s.intervals ?? allIntervals());
          intervals[unit] = {...intervals[unit], ...patch};
          return {
            ...s,
            intervals: showsEverywhere(intervals) ? null : intervals,
          };
        })
    );
  const groups = new Map<string, StudyField[]>();
  for (const field of fields) {
    const group = field.spec.group || 'Inputs';
    groups.set(group, [...(groups.get(group) ?? []), field]);
  }
  const styleInputs = groups.get('Style') ?? [];
  groups.delete('Style');
  const intervals = style.intervals ?? allIntervals();
  const inputField = (field: StudyField) => (
    <InputField
      key={field.name}
      field={field}
      value={values[field.name]}
      error={errors[field.name]}
      onChange={value =>
        void edit(() => void setValues(v => ({...v, [field.name]: value})))
      }
    />
  );
  return (
    <div className="dialog-backdrop" onPointerDown={cancel}>
      <div
        ref={dialog}
        className="dialog indicator-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="indicator-dialog-title"
        data-testid="indicator-settings"
        onPointerDown={event => void event.stopPropagation()}
      >
        <header className="dialog__head">
          <h2 id="indicator-dialog-title">{entry?.title ?? name}</h2>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
            aria-label="Close settings"
            onClick={cancel}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </header>
        <form
          className="dialog__body"
          onSubmit={event => {
            event.preventDefault();
            save();
          }}
        >
          <div
            className="indicator-dialog__tabs"
            role="tablist"
            aria-label="Settings sections"
          >
            {TABS.map(item => (
              <button
                key={item.id}
                type="button"
                role="tab"
                id={`indicator-tab-${item.id}`}
                aria-controls={`indicator-panel-${item.id}`}
                aria-selected={tab === item.id}
                tabIndex={tab === item.id ? 0 : -1}
                data-testid={`indicator-tab-${item.id}`}
                className="indicator-dialog__tab"
                onClick={() => void setTab(item.id)}
              >
                {item.title}
              </button>
            ))}
          </div>
          {tab === 'inputs' && (
            <div
              id="indicator-panel-inputs"
              role="tabpanel"
              aria-labelledby="indicator-tab-inputs"
              className="indicator-dialog__panel"
            >
              {description && (
                <p className="indicator-dialog__help">{description}</p>
              )}
              {groups.size === 0 && (
                <p className="indicator-dialog__help">
                  This script has no inputs.
                </p>
              )}
              {[...groups].map(([group, items]) => (
                <fieldset key={group} className="indicator-dialog__group">
                  <legend>{group}</legend>
                  {items.map(inputField)}
                </fieldset>
              ))}
            </div>
          )}
          {tab === 'style' && (
            <div
              id="indicator-panel-style"
              role="tabpanel"
              aria-labelledby="indicator-tab-style"
              className="indicator-dialog__panel"
            >
              {styleInputs.length > 0 && (
                <fieldset className="indicator-dialog__group">
                  <legend>Style inputs</legend>
                  {styleInputs.map(inputField)}
                </fieldset>
              )}
              {!result && (
                <p className="indicator-dialog__help">
                  Plots, levels and fills appear here once the study has run on
                  this chart.
                </p>
              )}
              {plots.length > 0 && (
                <fieldset className="indicator-dialog__group">
                  <legend>Plots</legend>
                  {plots.map(plot => {
                    const base = result?.plot_styles?.[plot.name] ?? {};
                    const own = style.plots[plot.name] ?? {};
                    const label = plot.name;
                    return (
                      <div
                        key={plot.name}
                        className="indicator-dialog__row"
                        data-testid={`style-plot-${plot.name}`}
                      >
                        <label className="j-check indicator-dialog__row-name">
                          <input
                            type="checkbox"
                            checked={own.visible !== false}
                            aria-label={`Show ${label}`}
                            onChange={event =>
                              void setPlot(plot.name, {
                                visible: event.target.checked,
                              })
                            }
                          />
                          {label}
                        </label>
                        <input
                          type="color"
                          aria-label={`Color of ${label}`}
                          value={colors[plot.name] ?? hex6(base.color)}
                          onChange={event =>
                            void edit(
                              () =>
                                void setColors(c => ({
                                  ...c,
                                  [plot.name]: event.target.value,
                                }))
                            )
                          }
                        />
                        <select
                          className="j-select"
                          aria-label={`Width of ${label}`}
                          value={String(
                            own.width ??
                              Math.min(4, Math.max(1, Number(base.width) || 1))
                          )}
                          onChange={event =>
                            void setPlot(plot.name, {
                              width: Number(event.target.value),
                            })
                          }
                        >
                          {[1, 2, 3, 4].map(width => (
                            <option key={width} value={width}>
                              {width}px
                            </option>
                          ))}
                        </select>
                        {hasPlotType(base) && (
                          <select
                            className="j-select"
                            aria-label={`Plot type of ${label}`}
                            value={
                              own.plot_type ??
                              (PLOT_TYPES.find(item => item === base.style) ||
                                'line')
                            }
                            onChange={event => {
                              const chosen = PLOT_TYPES.find(
                                item => item === event.target.value
                              );
                              if (chosen) {
                                setPlot(plot.name, {plot_type: chosen});
                              }
                            }}
                          >
                            {PLOT_TYPES.map(item => (
                              <option key={item} value={item}>
                                {PLOT_TYPE_LABELS[item]}
                              </option>
                            ))}
                          </select>
                        )}
                        <select
                          className="j-select"
                          aria-label={`Line style of ${label}`}
                          value={own.line_style ?? 'solid'}
                          onChange={event => {
                            const chosen = LINE_STYLES.find(
                              item => item === event.target.value
                            );
                            if (chosen) {
                              setPlot(plot.name, {line_style: chosen});
                            }
                          }}
                        >
                          {LINE_STYLES.map(item => (
                            <option key={item} value={item}>
                              {item}
                            </option>
                          ))}
                        </select>
                      </div>
                    );
                  })}
                </fieldset>
              )}
              {levels.length > 0 && (
                <fieldset className="indicator-dialog__group">
                  <legend>Levels</legend>
                  {levels.map(level => {
                    const own = style.levels[level.id] ?? {};
                    const price =
                      typeof level.data.price === 'number'
                        ? level.data.price
                        : 0;
                    return (
                      <div
                        key={level.id}
                        className="indicator-dialog__row"
                        data-testid={`style-level-${level.id}`}
                      >
                        <label className="j-check indicator-dialog__row-name">
                          <input
                            type="checkbox"
                            checked={own.visible !== false}
                            aria-label={`Show ${level.id}`}
                            onChange={event =>
                              void setLevel(level.id, {
                                visible: event.target.checked,
                              })
                            }
                          />
                          {level.id}
                        </label>
                        <LevelValue
                          label={level.id}
                          value={own.value ?? price}
                          onChange={value => void setLevel(level.id, {value})}
                        />
                        <input
                          type="color"
                          aria-label={`Color of ${level.id}`}
                          value={own.color ?? hex6(level.data.color, '#8fa5b3')}
                          onChange={event =>
                            void setLevel(level.id, {
                              color: event.target.value,
                            })
                          }
                        />
                        <select
                          className="j-select"
                          aria-label={`Line style of ${level.id}`}
                          value={
                            own.line_style ??
                            (LINE_STYLES.find(
                              item => item === level.data.style
                            ) ||
                              'dashed')
                          }
                          onChange={event => {
                            const chosen = LINE_STYLES.find(
                              item => item === event.target.value
                            );
                            if (chosen) {
                              setLevel(level.id, {line_style: chosen});
                            }
                          }}
                        >
                          {LINE_STYLES.map(item => (
                            <option key={item} value={item}>
                              {item}
                            </option>
                          ))}
                        </select>
                      </div>
                    );
                  })}
                </fieldset>
              )}
              {fills.length > 0 && (
                <fieldset className="indicator-dialog__group">
                  <legend>Fills</legend>
                  {fills.map(fill => {
                    const own = style.fills[fill.id] ?? {};
                    const label = `${String(fill.data.first)} – ${String(fill.data.second)}`;
                    const opacity =
                      own.opacity ??
                      (typeof fill.data.opacity === 'number'
                        ? fill.data.opacity
                        : 0.15);
                    return (
                      <div
                        key={fill.id}
                        className="indicator-dialog__row"
                        data-testid={`style-fill-${fill.id}`}
                      >
                        <label className="j-check indicator-dialog__row-name">
                          <input
                            type="checkbox"
                            checked={own.visible !== false}
                            aria-label={`Show fill ${label}`}
                            onChange={event =>
                              void setFill(fill.id, {
                                visible: event.target.checked,
                              })
                            }
                          />
                          {label}
                        </label>
                        <input
                          type="color"
                          aria-label={`Color of fill ${label}`}
                          value={own.color ?? hex6(fill.data.color)}
                          onChange={event =>
                            void setFill(fill.id, {color: event.target.value})
                          }
                        />
                        <input
                          type="range"
                          min={0}
                          max={100}
                          aria-label={`Opacity of fill ${label}`}
                          value={Math.round(opacity * 100)}
                          onChange={event =>
                            void setFill(fill.id, {
                              opacity: Number(event.target.value) / 100,
                            })
                          }
                        />
                      </div>
                    );
                  })}
                </fieldset>
              )}
              <fieldset className="indicator-dialog__group">
                <legend>Outputs</legend>
                <div className="indicator-dialog__row">
                  <label
                    className="j-label indicator-dialog__row-name"
                    htmlFor="study-precision"
                  >
                    Precision
                  </label>
                  <select
                    id="study-precision"
                    className="j-select"
                    value={style.precision === null ? '' : style.precision}
                    onChange={event =>
                      void edit(
                        () =>
                          void setStyle(s => ({
                            ...s,
                            precision:
                              event.target.value === ''
                                ? null
                                : Number(event.target.value),
                          }))
                      )
                    }
                  >
                    <option value="">Default</option>
                    {[0, 1, 2, 3, 4, 5, 6, 7, 8].map(digits => (
                      <option key={digits} value={digits}>
                        {digits}
                      </option>
                    ))}
                  </select>
                </div>
                {(
                  [
                    ['scale_labels', 'Labels on price scale'],
                    ['status_values', 'Values in status line'],
                    ['status_inputs', 'Inputs in status line'],
                  ] as const
                ).map(([key, label]) => (
                  <label key={key} className="j-check">
                    <input
                      type="checkbox"
                      checked={style[key]}
                      onChange={event =>
                        void edit(
                          () =>
                            void setStyle(s => ({
                              ...s,
                              [key]: event.target.checked,
                            }))
                        )
                      }
                    />
                    {label}
                  </label>
                ))}
              </fieldset>
            </div>
          )}
          {tab === 'visibility' && (
            <div
              id="indicator-panel-visibility"
              role="tabpanel"
              aria-labelledby="indicator-tab-visibility"
              className="indicator-dialog__panel"
            >
              <fieldset className="indicator-dialog__group">
                <legend>Show on intervals</legend>
                {INTERVAL_UNITS.map(unit => {
                  const range = intervals[unit];
                  return (
                    <div
                      key={unit}
                      className="indicator-dialog__row"
                      data-testid={`visibility-${unit}`}
                    >
                      <label className="j-check indicator-dialog__row-name">
                        <input
                          type="checkbox"
                          checked={range.enabled}
                          aria-label={`Show on ${UNIT_LABELS[unit]}`}
                          onChange={event =>
                            void setInterval(unit, {
                              enabled: event.target.checked,
                            })
                          }
                        />
                        {UNIT_LABELS[unit]}
                      </label>
                      <IntervalBound
                        label={`${UNIT_LABELS[unit]} from`}
                        value={range.from}
                        limit={INTERVAL_LIMITS[unit]}
                        disabled={!range.enabled}
                        onChange={from =>
                          void setInterval(unit, {
                            from,
                            to: Math.max(from, range.to),
                          })
                        }
                      />
                      <span className="j-muted">to</span>
                      <IntervalBound
                        label={`${UNIT_LABELS[unit]} to`}
                        value={range.to}
                        limit={INTERVAL_LIMITS[unit]}
                        disabled={!range.enabled}
                        onChange={to =>
                          void setInterval(unit, {
                            to,
                            from: Math.min(to, range.from),
                          })
                        }
                      />
                    </div>
                  );
                })}
              </fieldset>
            </div>
          )}
          <footer className="dialog__foot">
            <button
              type="button"
              className="j-btn j-btn--ghost"
              onClick={reset}
            >
              Reset to defaults
            </button>
            <span className="dialog__spacer" />
            <button
              type="button"
              className="j-btn"
              data-testid="indicator-settings-cancel"
              onClick={cancel}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="j-btn j-btn--primary"
              data-testid="indicator-settings-save"
            >
              Save
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}

/**
 * Renders a level value field that applies finite numbers only.
 * @param props Level name, value and change callback.
 * @return Text field.
 */
function LevelValue({
  label,
  value,
  onChange,
}: {
  label: string;
  value: number;
  onChange: (value: number) => void;
}): ReactElement {
  const [text, setText] = useState(String(value));
  return (
    <input
      className="j-input j-tabular indicator-dialog__number"
      inputMode="decimal"
      aria-label={`Value of ${label}`}
      value={text}
      onChange={event => {
        setText(event.target.value);
        const number = Number(event.target.value);
        if (event.target.value.trim() !== '' && Number.isFinite(number)) {
          onChange(number);
        }
      }}
    />
  );
}

/**
 * Renders one bound of an interval range, clamped to the unit's limit.
 * @param props Label, value, limit, disabled state and change callback.
 * @return Number field.
 */
function IntervalBound({
  label,
  value,
  limit,
  disabled,
  onChange,
}: {
  label: string;
  value: number;
  limit: number;
  disabled: boolean;
  onChange: (value: number) => void;
}): ReactElement {
  return (
    <input
      type="number"
      className="j-input j-tabular indicator-dialog__number"
      aria-label={label}
      min={1}
      max={limit}
      value={value}
      disabled={disabled}
      onChange={event => {
        const number = Math.round(Number(event.target.value));
        if (Number.isFinite(number)) {
          onChange(Math.min(limit, Math.max(1, number)));
        }
      }}
    />
  );
}

/**
 * Renders one input control: checkbox, choice list, color, number or text.
 * @param props Field, current value, error and change callback.
 * @return Field markup with its help text.
 */
function InputField({
  field,
  value,
  error,
  onChange,
}: {
  field: StudyField;
  value: unknown;
  error: string | undefined;
  onChange: (value: unknown) => void;
}): ReactElement {
  const {name, spec} = field;
  const id = `input-${name}`;
  const label = spec.title || name.replace(/_/g, ' ');
  const help =
    error ??
    `${spec.tooltip ? `${spec.tooltip} ` : ''}Default ${String(spec.default)}.`;
  if (typeof spec.default === 'boolean') {
    return (
      <div className="indicator-dialog__field">
        <label className="j-check">
          <input
            id={id}
            type="checkbox"
            checked={value === true}
            onChange={event => void onChange(event.target.checked)}
          />
          {label}
        </label>
        <p className="indicator-dialog__help">{help}</p>
      </div>
    );
  }
  let control: ReactElement;
  if (spec.options) {
    control = (
      <select
        id={id}
        className="j-select"
        value={String(value ?? '')}
        onChange={event => {
          const option = spec.options?.find(
            item => String(item) === event.target.value
          );
          onChange(option ?? event.target.value);
        }}
      >
        {spec.options.map(option => (
          <option key={String(option)} value={String(option)}>
            {String(option)}
          </option>
        ))}
      </select>
    );
  } else if (typeof spec.default === 'string' && spec.default.startsWith('#')) {
    control = (
      <input
        id={id}
        type="color"
        value={HEX.test(String(value)) ? String(value) : spec.default}
        onChange={event => void onChange(event.target.value)}
      />
    );
  } else {
    control = (
      <input
        id={id}
        className="j-input j-tabular"
        inputMode={typeof spec.default === 'number' ? 'decimal' : 'text'}
        value={String(value ?? '')}
        aria-invalid={error ? true : undefined}
        aria-describedby={`${id}-help`}
        onChange={event => void onChange(event.target.value)}
      />
    );
  }
  return (
    <div className="indicator-dialog__field">
      <label className="j-label" htmlFor={id}>
        {label}
      </label>
      {control}
      <p
        id={`${id}-help`}
        className={error ? 'indicator-dialog__error' : 'indicator-dialog__help'}
      >
        {help}
      </p>
    </div>
  );
}
