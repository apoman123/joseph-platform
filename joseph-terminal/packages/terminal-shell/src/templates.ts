/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart templates: named chart presentations (style, scale,
 * volume, studies with their inputs and colors, separators and the chart
 * settings with their per-theme colours) that can be applied to any chart.
 * Templates never carry an instrument, so applying one cannot move a chart
 * to another venue. Older templates are migrated when loaded: schema v1
 * held indicator layers, schema v2 had no chart settings (applying one
 * keeps the chart's settings).
 */

import type {ChartState} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {sanitizeChartSettings} from './chart-settings';
import type {WorkspaceStorage} from './persistence';
import {studiesFromLayers} from './study-migration';
import {migrateStudyV2} from './study-style';
import type {ChartPresentation} from './workspace';

/** Storage key of the template list, stored as one JSON array. */
export const TEMPLATE_STORAGE_KEY = 'joseph.chartTemplates.v1';

/** Maximum templates kept; saving beyond it drops the oldest. */
export const MAX_TEMPLATES = 50;

/** Saved chart template. */
export interface ChartTemplate {
  /** Document version: 3 since templates hold chart settings. */
  schema_version: 3;
  /** Unique id. */
  template_id: string;
  /** User-visible name, unique ignoring case. */
  name: string;
  /** Creation time (UTC epoch ms). */
  created_at_ms: number;
  /** Captured presentation. */
  presentation: ChartPresentation;
}

/**
 * Captures a chart's presentation as a deep copy.
 * @param chart Chart to capture.
 * @return Presentation only: no chart id, instrument, timeframe,
 *     comparisons, feed mode, link group or viewport.
 */
export function presentationOf(chart: ChartState): ChartPresentation {
  const settings = sanitizeChartSettings(chart.settings);
  return {
    chart_type: chart.chart_type,
    price_scale: chart.price_scale,
    show_volume: chart.show_volume,
    studies: structuredClone(chart.studies),
    session_separators: chart.session_separators === true,
    // A chart at its defaults saves empty settings, so applying the
    // template also returns the other chart to its defaults.
    settings: settings ? structuredClone(settings) : {},
  };
}

/**
 * Creates a template from a chart.
 * @param chart Chart to capture.
 * @param name Template name; trimmed and cut to 60 characters.
 * @param id Unique template id.
 * @param nowMs Creation time (UTC epoch ms).
 * @return Template.
 * @throws `Error` when the name is empty after trimming; its message is
 *     shown to the user.
 */
export function createTemplate(
  chart: ChartState,
  name: string,
  id: string,
  nowMs: number
): ChartTemplate {
  const trimmed = name.trim().slice(0, 60);
  if (!trimmed) throw new Error(translate('Give the template a name', 'shell'));
  return {
    schema_version: 3,
    template_id: id,
    name: trimmed,
    created_at_ms: nowMs,
    presentation: presentationOf(chart),
  };
}

/**
 * Migrates a template to schema v3: v1 indicator layers become studies,
 * studies saved before workspace schema v3 get their style
 * (`migrateStudyV2`), and stored chart settings are cleaned (invalid values
 * dropped). v1 and v2 templates hold no settings, so applying them keeps
 * the chart's settings. Other values are returned unchanged.
 * @param value Candidate, usually from storage.
 * @return The v3 candidate.
 */
export function migrateTemplate(value: unknown): unknown {
  if (!value || typeof value !== 'object') return value;
  const t = value as {schema_version?: unknown; presentation?: unknown};
  if (
    t.schema_version !== 1 &&
    t.schema_version !== 2 &&
    t.schema_version !== 3
  ) {
    return value;
  }
  const presentation = (t.presentation ?? {}) as Record<string, unknown>;
  const {indicator_layers: layers, settings, ...rest} = presentation;
  const studies =
    t.schema_version === 1 ? studiesFromLayers(layers) : presentation.studies;
  const kept = t.schema_version === 1 ? rest : {...rest};
  return {
    ...t,
    schema_version: 3,
    presentation: {
      ...kept,
      studies: Array.isArray(studies) ? studies.map(migrateStudyV2) : studies,
      ...(t.schema_version === 3 && settings !== undefined
        ? {settings: sanitizeChartSettings(settings) ?? {}}
        : {}),
    },
  };
}

/**
 * Validates an untrusted template's shape. The study entries and enum
 * values are not checked.
 * @param value Candidate, usually from storage.
 * @return True when the value has the template shape.
 */
export function isChartTemplate(value: unknown): value is ChartTemplate {
  if (!value || typeof value !== 'object') return false;
  const t = value as Partial<ChartTemplate>;
  const p = t.presentation as Partial<ChartPresentation> | undefined;
  return (
    t.schema_version === 3 &&
    typeof t.template_id === 'string' &&
    typeof t.name === 'string' &&
    typeof t.created_at_ms === 'number' &&
    !!p &&
    typeof p.chart_type === 'string' &&
    typeof p.price_scale === 'string' &&
    typeof p.show_volume === 'boolean' &&
    Array.isArray(p.studies)
  );
}

/** Loads and saves templates; unreadable entries are skipped, not lost. */
export class TemplateRepository {
  /**
   * Creates the repository.
   * @param storage Storage holding the list under `TEMPLATE_STORAGE_KEY`.
   */
  constructor(private readonly storage: WorkspaceStorage) {}

  /**
   * Loads templates, newest first.
   * @return Valid templates; empty when nothing is stored or the stored text
   *     is not a JSON array.
   */
  list(): ChartTemplate[] {
    try {
      const raw = this.storage.getItem(TEMPLATE_STORAGE_KEY);
      const parsed: unknown = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed)
        ? parsed
            .map(migrateTemplate)
            .filter(isChartTemplate)
            .sort((a, b) => b.created_at_ms - a.created_at_ms)
        : [];
    } catch {
      return [];
    }
  }

  /**
   * Saves a template first in the list, replacing any template whose name
   * matches ignoring case, and keeps at most `MAX_TEMPLATES`.
   * @param template Template to save.
   * @return Updated list, newest first.
   */
  save(template: ChartTemplate): ChartTemplate[] {
    const others = this.list().filter(
      t => t.name.toLowerCase() !== template.name.toLowerCase()
    );
    const next = [template, ...others].slice(0, MAX_TEMPLATES);
    this.storage.setItem(TEMPLATE_STORAGE_KEY, JSON.stringify(next));
    return next;
  }

  /**
   * Deletes a template; an unknown id leaves the list as it is.
   * @param templateId Id of the template to delete.
   * @return Updated list, newest first.
   */
  remove(templateId: string): ChartTemplate[] {
    const next = this.list().filter(t => t.template_id !== templateId);
    this.storage.setItem(TEMPLATE_STORAGE_KEY, JSON.stringify(next));
    return next;
  }
}
