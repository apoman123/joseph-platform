/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drawing defaults and templates, per tool, saved in this
 * browser: the look new drawings of a tool start with (the style bar's
 * star, "use for new drawings"), and named templates (save, apply, delete,
 * "Keep text"). Reset to default forgets a tool's default. Everything can
 * be exported to a JSON file and imported again.
 *
 * A look holds the contract style fields, the tool props and, for
 * templates saved with "Keep text", the text; never anchors, ids or flags.
 * Imported files are untrusted: unknown keys, bad colours and oversized
 * values are dropped field by field.
 */

import type {DrawingStyle} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {WorkspaceStorage} from './persistence';

/** Storage key of the defaults and templates (one JSON document). */
export const DRAWING_TEMPLATES_KEY = 'joseph.drawingTemplates.v1';

/** Most templates kept per tool. */
export const MAX_DRAWING_TEMPLATES = 50;

/** Largest stored props object, as JSON text length. */
const MAX_PROPS_JSON = 64 * 1024;

/** Longest template name. */
const MAX_NAME = 60;

/** A drawing look: what a default or a template carries. */
export interface DrawingLookData {
  /** Contract style fields. */
  style: Partial<DrawingStyle>;
  /** Tool props (levels, sizing, text placement...). */
  props: Record<string, unknown>;
  /** Text, only in templates saved with "Keep text". */
  text?: string | null;
}

/** A named template of one tool. */
export interface DrawingTemplate {
  /** User-visible name, unique per tool ignoring case. */
  name: string;
  /** Tool id the template belongs to. */
  tool_id: string;
  /** Creation time, UTC epoch ms. */
  created_at_ms: number;
  /** The look. */
  look: DrawingLookData;
}

/** Stored or exported file. */
export interface DrawingTemplatesFile {
  /** File version. */
  schema_version: 1;
  /** Default look per tool id. */
  defaults: Record<string, DrawingLookData>;
  /** Named templates, newest first. */
  templates: DrawingTemplate[];
}

/** Colour pattern of the drawing contract. */
const COLOR = /^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/;

/**
 * Returns whether a value is a plain object.
 * @param value Candidate.
 * @return True for non-null, non-array objects.
 */
function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

/**
 * Keeps the valid contract style fields of an untrusted object.
 * @param raw Candidate style.
 * @return Style fields that pass the contract checks.
 */
export function sanitizeDrawingStyle(raw: unknown): Partial<DrawingStyle> {
  if (!isRecord(raw)) return {};
  const style: Partial<DrawingStyle> = {};
  if (typeof raw.color === 'string' && COLOR.test(raw.color)) {
    style.color = raw.color;
  }
  if (
    Number.isInteger(raw.line_width) &&
    Number(raw.line_width) >= 1 &&
    Number(raw.line_width) <= 50
  ) {
    style.line_width = Number(raw.line_width);
  }
  if (
    raw.line_style === 'solid' ||
    raw.line_style === 'dashed' ||
    raw.line_style === 'dotted'
  ) {
    style.line_style = raw.line_style;
  }
  if (
    raw.fill_color === null ||
    (typeof raw.fill_color === 'string' && COLOR.test(raw.fill_color))
  ) {
    style.fill_color = raw.fill_color;
  }
  if (
    raw.text_color === null ||
    (typeof raw.text_color === 'string' && COLOR.test(raw.text_color))
  ) {
    style.text_color = raw.text_color;
  }
  if (
    Number.isInteger(raw.font_size) &&
    Number(raw.font_size) >= 8 &&
    Number(raw.font_size) <= 48
  ) {
    style.font_size = Number(raw.font_size);
  }
  for (const key of ['extend_left', 'extend_right', 'show_labels'] as const) {
    if (typeof raw[key] === 'boolean') style[key] = raw[key];
  }
  return style;
}

/**
 * Reads an untrusted look.
 * @param raw Candidate.
 * @return Look, or null when it is not an object.
 */
function sanitizeLook(raw: unknown): DrawingLookData | null {
  if (!isRecord(raw)) return null;
  const props =
    isRecord(raw.props) && JSON.stringify(raw.props).length <= MAX_PROPS_JSON
      ? structuredClone(raw.props)
      : {};
  const look: DrawingLookData = {style: sanitizeDrawingStyle(raw.style), props};
  if (raw.text === null || typeof raw.text === 'string') {
    look.text = raw.text === null ? null : raw.text.slice(0, 2000);
  }
  return look;
}

/**
 * Reads an untrusted file into a valid one.
 * @param raw Parsed JSON.
 * @return File, or null when it is not a drawing templates file.
 */
function sanitizeFile(raw: unknown): DrawingTemplatesFile | null {
  if (!isRecord(raw) || raw.schema_version !== 1) return null;
  const defaults: Record<string, DrawingLookData> = {};
  if (isRecord(raw.defaults)) {
    for (const [toolId, value] of Object.entries(raw.defaults)) {
      const look = sanitizeLook(value);
      if (look && toolId.length > 0 && toolId.length <= 128) {
        // A default never carries text.
        delete look.text;
        defaults[toolId] = look;
      }
    }
  }
  const templates: DrawingTemplate[] = [];
  if (Array.isArray(raw.templates)) {
    for (const item of raw.templates as unknown[]) {
      if (!isRecord(item)) continue;
      const look = sanitizeLook(item.look);
      const name = typeof item.name === 'string' ? item.name.trim() : '';
      const toolId = typeof item.tool_id === 'string' ? item.tool_id : '';
      if (!look || !name || !toolId || toolId.length > 128) continue;
      templates.push({
        name: name.slice(0, MAX_NAME),
        tool_id: toolId,
        created_at_ms:
          typeof item.created_at_ms === 'number' ? item.created_at_ms : 0,
        look,
      });
    }
  }
  return {schema_version: 1, defaults, templates};
}

/**
 * Returns the look of a drawing for a default or a template: its style
 * and props, without geometry derived by the reference tools
 * (`reference_data`), and its text when `keepText` is set.
 * @param drawing Drawing style, props and text.
 * @param keepText Whether the look keeps the text.
 * @return Look (deep copy).
 */
export function lookOfDrawing(
  drawing: {
    style: DrawingStyle;
    props?: unknown;
    text?: string | null;
  },
  keepText: boolean
): DrawingLookData {
  const props = isRecord(drawing.props) ? structuredClone(drawing.props) : {};
  delete props.reference_data;
  const look: DrawingLookData = {style: {...drawing.style}, props};
  if (keepText) look.text = drawing.text ?? null;
  return look;
}

/** Loads and saves drawing defaults and templates. */
export class DrawingTemplateRepository {
  private readonly listeners = new Set<() => void>();

  /**
   * Creates the repository.
   * @param storage Storage holding `DRAWING_TEMPLATES_KEY`.
   */
  constructor(private readonly storage: WorkspaceStorage) {}

  /**
   * Reads the stored file.
   * @return File (empty when nothing valid is stored).
   */
  private read(): DrawingTemplatesFile {
    try {
      const raw = this.storage.getItem(DRAWING_TEMPLATES_KEY);
      const file = raw ? sanitizeFile(JSON.parse(raw)) : null;
      return file ?? {schema_version: 1, defaults: {}, templates: []};
    } catch {
      return {schema_version: 1, defaults: {}, templates: []};
    }
  }

  /**
   * Writes the file and notifies listeners.
   * @param file File to store.
   */
  private write(file: DrawingTemplatesFile): void {
    this.storage.setItem(DRAWING_TEMPLATES_KEY, JSON.stringify(file));
    for (const listener of [...this.listeners]) {
      listener();
    }
  }

  /**
   * Subscribes to changes.
   * @param listener Called after every change.
   * @return Disposer.
   */
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /**
   * Returns the default look of a tool.
   * @param toolId Tool id.
   * @return Look, or null when the tool uses its own defaults.
   */
  defaultFor(toolId: string): DrawingLookData | null {
    return this.read().defaults[toolId] ?? null;
  }

  /**
   * Makes a look the default for new drawings of a tool.
   * @param toolId Tool id.
   * @param look Look (its text is not kept).
   */
  setDefault(toolId: string, look: DrawingLookData): void {
    const file = this.read();
    const {text: _text, ...rest} = sanitizeLook(look) ?? {
      style: {},
      props: {},
    };
    file.defaults[toolId] = rest;
    this.write(file);
  }

  /**
   * Forgets a tool's default, so new drawings use the tool's own look.
   * @param toolId Tool id.
   */
  resetDefault(toolId: string): void {
    const file = this.read();
    if (!(toolId in file.defaults)) return;
    delete file.defaults[toolId];
    this.write(file);
  }

  /**
   * Lists a tool's templates, newest first.
   * @param toolId Tool id.
   * @return Templates.
   */
  templates(toolId: string): DrawingTemplate[] {
    return this.read()
      .templates.filter(t => t.tool_id === toolId)
      .sort((a, b) => b.created_at_ms - a.created_at_ms);
  }

  /**
   * Saves a named template, replacing the tool's template of the same name
   * (ignoring case), and keeps at most `MAX_DRAWING_TEMPLATES` per tool.
   * @param toolId Tool id.
   * @param name Name; trimmed and cut to 60 characters.
   * @param look Look to save.
   * @param nowMs Creation time.
   * @return Saved template.
   * @throws `Error` when the name is empty; its message is shown.
   */
  saveTemplate(
    toolId: string,
    name: string,
    look: DrawingLookData,
    nowMs: number
  ): DrawingTemplate {
    const trimmed = name.trim().slice(0, MAX_NAME);
    if (!trimmed) {
      throw new Error(translate('Give the template a name.', 'shell'));
    }
    const file = this.read();
    const template: DrawingTemplate = {
      name: trimmed,
      tool_id: toolId,
      created_at_ms: nowMs,
      look: sanitizeLook(look) ?? {style: {}, props: {}},
    };
    const others = file.templates.filter(
      t =>
        t.tool_id !== toolId || t.name.toLowerCase() !== trimmed.toLowerCase()
    );
    const mine = [template, ...others.filter(t => t.tool_id === toolId)].slice(
      0,
      MAX_DRAWING_TEMPLATES
    );
    file.templates = [...mine, ...others.filter(t => t.tool_id !== toolId)];
    this.write(file);
    return template;
  }

  /**
   * Deletes a template.
   * @param toolId Tool id.
   * @param name Template name (ignoring case).
   */
  removeTemplate(toolId: string, name: string): void {
    const file = this.read();
    file.templates = file.templates.filter(
      t => t.tool_id !== toolId || t.name.toLowerCase() !== name.toLowerCase()
    );
    this.write(file);
  }

  /**
   * Exports every default and template.
   * @return Pretty JSON text of a `DrawingTemplatesFile`.
   */
  exportJson(): string {
    return `${JSON.stringify(this.read(), null, 2)}\n`;
  }

  /**
   * Imports a file: its defaults replace the same tools' defaults, its
   * templates replace same-named ones.
   * @param text JSON text of a `DrawingTemplatesFile`.
   * @return Counts imported.
   * @throws `Error` when the text is not such a file; its message is shown.
   */
  importJson(text: string): {defaults: number; templates: number} {
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw new Error(translate('The file is not JSON.', 'shell'));
    }
    const incoming = sanitizeFile(parsed);
    if (!incoming) {
      throw new Error(
        translate('The file is not a drawing templates export.', 'shell')
      );
    }
    const file = this.read();
    Object.assign(file.defaults, incoming.defaults);
    const key = (t: DrawingTemplate) => `${t.tool_id}\n${t.name.toLowerCase()}`;
    const replaced = new Set(incoming.templates.map(key));
    file.templates = [
      ...incoming.templates,
      ...file.templates.filter(t => !replaced.has(key(t))),
    ];
    this.write(file);
    return {
      defaults: Object.keys(incoming.defaults).length,
      templates: incoming.templates.length,
    };
  }
}
