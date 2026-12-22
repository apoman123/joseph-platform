/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Template menu of the drawing style bar: apply or delete a
 * saved template of the tool, save the drawing's look under a name ("Keep
 * text" is offered when the drawing has text), apply the default for new
 * drawings, reset to the tool's factory look, forget the default, and
 * export or import every template and default as a JSON file.
 */

'use client';
import type {DrawingDocument} from '@joseph/contracts';
import type {DrawingLook, ToolPlugin} from '@joseph/drawing-core';
import {lookOfDrawing} from '@joseph/terminal-shell';
import {themeFromCss} from '@joseph/chart-core';
import {useRef, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';

/** Menu props. */
export interface DrawingTemplateMenuProps {
  /** Runtime (templates, notifier). */
  runtime: TerminalRuntime;
  /** Selected drawing. */
  doc: DrawingDocument;
  /** Its tool. */
  tool: ToolPlugin;
  /** Whether the drawing is locked (applying is refused). */
  locked: boolean;
  /** Applies a look to the drawing as one undo entry. */
  onApply: (look: DrawingLook) => void;
  /** Closes the menu. */
  onClose: () => void;
}

/**
 * Returns the tool's factory look (its own default style and props).
 * @param tool Tool plugin.
 * @return Look.
 */
function factoryLook(tool: ToolPlugin): DrawingLook {
  const css =
    typeof document !== 'undefined'
      ? (name: string) =>
          getComputedStyle(document.documentElement).getPropertyValue(name)
      : () => '';
  const theme = themeFromCss(css);
  return {
    style: tool.defaultStyle({
      user: theme.user,
      text: theme.text,
      bid: theme.bid,
      ask: theme.ask,
      background: theme.background,
      fontFamily: theme.fontFamily,
    }),
    props: tool.defaultProps?.() ?? {},
  };
}

/**
 * Renders the template menu.
 * @param props Menu props.
 * @return Menu.
 */
export function DrawingTemplateMenu({
  runtime,
  doc,
  tool,
  locked,
  onApply,
  onClose,
}: DrawingTemplateMenuProps): ReactElement {
  const {t} = useTranslation('shell');
  const repository = runtime.drawing.templates;
  const [name, setName] = useState('');
  const [keepText, setKeepText] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const templates = repository.templates(doc.tool_id);
  const userDefault = repository.defaultFor(doc.tool_id);
  const hasText = Boolean(doc.text);
  const notify = (message: string) =>
    void runtime.notifier.notify(message, 'info');
  return (
    <div
      className="j-menu style-bar__menu"
      role="menu"
      aria-label={t('Templates')}
      data-testid="drawing-template-menu"
    >
      {templates.map(template => (
        <div key={template.name} role="none" className="style-bar__menu-row">
          <button
            type="button"
            role="menuitem"
            className="j-menu__item"
            disabled={locked}
            data-testid={`drawing-template-${template.name}`}
            onClick={() => {
              onApply(template.look);
              onClose();
            }}
          >
            {template.name}
          </button>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--sm"
            aria-label={t('Delete template {{name}}', {
              name: template.name,
            })}
            onClick={() => {
              repository.removeTemplate(doc.tool_id, template.name);
              notify(t('Deleted template {{name}}.', {name: template.name}));
              onClose();
            }}
          >
            ×
          </button>
        </div>
      ))}
      {templates.length > 0 && <hr className="style-bar__menu-sep" />}
      <form
        className="style-bar__menu-form"
        onSubmit={event => {
          event.preventDefault();
          try {
            repository.saveTemplate(
              doc.tool_id,
              name,
              lookOfDrawing(doc, keepText && hasText),
              Date.now()
            );
            notify(t('Saved template {{name}}.', {name: name.trim()}));
            onClose();
          } catch (failure) {
            runtime.notifier.notify(
              failure instanceof Error ? failure.message : String(failure),
              'warning'
            );
          }
        }}
      >
        <input
          className="j-input"
          aria-label={t('Template name')}
          placeholder={t('Save as…')}
          maxLength={60}
          value={name}
          data-testid="drawing-template-name"
          onChange={event => void setName(event.target.value)}
        />
        {hasText && (
          <label className="j-check">
            <input
              type="checkbox"
              checked={keepText}
              onChange={event => void setKeepText(event.target.checked)}
            />
            {t('Keep text')}
          </label>
        )}
        <button
          type="submit"
          className="j-btn j-btn--sm"
          data-testid="drawing-template-save"
        >
          {t('Save')}
        </button>
      </form>
      <hr className="style-bar__menu-sep" />
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        disabled={locked || !userDefault}
        onClick={() => {
          if (userDefault) onApply(userDefault);
          onClose();
        }}
      >
        {t('Apply default')}
      </button>
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        disabled={locked}
        data-testid="drawing-template-reset"
        onClick={() => {
          onApply(factoryLook(tool));
          onClose();
        }}
      >
        {t('Reset to default')}
      </button>
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        disabled={!userDefault}
        onClick={() => {
          repository.resetDefault(doc.tool_id);
          notify(
            t('New {{tool}} drawings use the standard look again.', {
              tool: tool.manifest.displayName.toLowerCase(),
            })
          );
          onClose();
        }}
      >
        {t('Forget default for new drawings')}
      </button>
      <hr className="style-bar__menu-sep" />
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        onClick={() => {
          const blob = new Blob([repository.exportJson()], {
            type: 'application/json',
          });
          const url = URL.createObjectURL(blob);
          const link = document.createElement('a');
          link.href = url;
          link.download = 'joseph-drawing-templates.json';
          link.click();
          URL.revokeObjectURL(url);
          onClose();
        }}
      >
        {t('Export templates…')}
      </button>
      <button
        type="button"
        role="menuitem"
        className="j-menu__item"
        onClick={() => void file.current?.click()}
      >
        {t('Import templates…')}
      </button>
      <input
        ref={file}
        type="file"
        accept="application/json,.json"
        hidden
        aria-label={t('Import drawing templates')}
        data-testid="drawing-template-import"
        onChange={event => {
          const chosen = event.target.files?.[0];
          if (!chosen) return;
          void chosen
            .text()
            .then(text => {
              const counts = repository.importJson(text);
              notify(
                t(
                  counts.templates === 1
                    ? counts.defaults === 1
                      ? 'Imported {{templates}} template and {{defaults}} default.'
                      : 'Imported {{templates}} template and {{defaults}} defaults.'
                    : counts.defaults === 1
                      ? 'Imported {{templates}} templates and {{defaults}} default.'
                      : 'Imported {{templates}} templates and {{defaults}} defaults.',
                  {templates: counts.templates, defaults: counts.defaults}
                )
              );
            })
            .catch(
              (failure: unknown) =>
                void runtime.notifier.notify(
                  failure instanceof Error ? failure.message : String(failure),
                  'warning'
                )
            )
            .finally(onClose);
        }}
      />
    </div>
  );
}
