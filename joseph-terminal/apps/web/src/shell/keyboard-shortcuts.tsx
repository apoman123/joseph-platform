/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Keyboard shortcut settings: the 76 actions of the keymap
 * contract by category, with recording, clearing, reset, conflict warnings,
 * browser-reserved alternatives and the actions the Terminal cannot run yet.
 *
 * Changes save at once to `runtime.keymap` (stable action id to chord), and
 * the hotkey dispatcher follows them. While a shortcut is recorded the
 * recorder button carries `data-shortcut-recorder`, so no Terminal hotkey
 * fires; Esc cancels, Delete or Backspace leaves the action without a key.
 *
 * Action and category titles come from the generated keymap contract
 * (`@joseph/contracts/default-keymap.json`, exported by the Rust
 * `joseph-terminal-keymap` crate), so the contract data is not translated
 * here; the renderer wraps each title in the `shell` catalog at render and
 * chord labels and key names stay verbatim.
 */

'use client';
import {comboFromEvent} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {
  DEFAULT_KEYMAP,
  TERMINAL_HOTKEYS,
  comboLabel,
  isAssignableCombo,
  isBrowserReservedCombo,
  resetShortcut,
  resolveKeymap,
  setShortcut,
  shortcutsForCombo,
  type ResolvedKeymap,
  type ResolvedShortcut,
} from '@joseph/terminal-shell';
import {X} from 'lucide-react';
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import styles from './keyboard-shortcuts.module.css';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {isMacPlatform} from './shortcuts';

/** Keys that only modify another key; the recorder waits past them. */
const MODIFIER_KEYS = new Set(['Shift', 'Control', 'Alt', 'Meta', 'AltGraph']);

/**
 * Describes what else a shortcut's combo does, for its warning line. The
 * message translates through the shared i18n instance (this runs outside
 * the React tree's `t`); titles it names are catalog keys of their own.
 * @param keymap Keymap in effect.
 * @param shortcut Shortcut of one action.
 * @param commandTitles Titles of registered commands by id.
 * @param mac Whether to use macOS key names.
 * @return Warning text in the active locale, or null when the combo is not
 *     shared.
 */
export function conflictWarning(
  keymap: ResolvedKeymap,
  shortcut: ResolvedShortcut,
  commandTitles: ReadonlyMap<string, string>,
  mac: boolean
): string | null {
  const combo = shortcut.combo;
  if (combo === null) return null;
  const sharing = shortcutsForCombo(keymap, combo);
  const others = sharing.filter(s => s.action.id !== shortcut.action.id);
  const parts: string[] = [];
  if (others.length > 0) {
    parts.push(
      translate('{{combo}} is also set for {{others}}.', 'shell', {
        combo: comboLabel(combo, mac),
        others: others.map(s => translate(s.action.title)).join(', '),
      })
    );
    const runs = sharing.find(s => s.command !== null);
    if (shortcut.command !== null && runs && runs !== shortcut) {
      parts.push(
        translate('{{title}} runs instead.', 'shell', {
          title: translate(runs.action.title),
        })
      );
    }
  }
  const fixed = TERMINAL_HOTKEYS[combo];
  const runsHere =
    shortcut.command !== null &&
    sharing.find(s => s.command !== null) === shortcut;
  if (fixed && runsHere) {
    parts.push(
      translate('It replaces the Terminal key for {{title}}.', 'shell', {
        title: translate(commandTitles.get(fixed) ?? fixed),
      })
    );
  }
  return parts.length > 0 ? parts.join(' ') : null;
}

/** Props of one shortcut row. */
interface RowProps {
  /** Shortcut of the action. */
  shortcut: ResolvedShortcut;
  /** Keymap in effect. */
  keymap: ResolvedKeymap;
  /** Titles of registered commands by id. */
  commandTitles: ReadonlyMap<string, string>;
  /** Whether to use macOS key names. */
  mac: boolean;
  /** Whether this row records a shortcut now. */
  recording: boolean;
  /** Starts or stops recording this row. */
  onRecording: (on: boolean) => void;
  /** Gives the action a combo, or none with null. */
  onSet: (combo: string | null) => void;
  /** Gives the action its default back. */
  onReset: () => void;
}

/**
 * Renders one action: its shortcut or recorder, warnings and buttons.
 * @param props Row props.
 * @return Table row.
 */
function ShortcutRow({
  shortcut,
  keymap,
  commandTitles,
  mac,
  recording,
  onRecording,
  onSet,
  onReset,
}: RowProps): ReactElement {
  const {action} = shortcut;
  const {t} = useTranslation('shell');
  // The action title is keymap contract data; translate it at render.
  const title = t(action.title);
  const [error, setError] = useState<string | null>(null);
  const recorder = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (recording) recorder.current?.focus();
  }, [recording]);
  const available = shortcut.command !== null;
  const warning = conflictWarning(keymap, shortcut, commandTitles, mac);
  const alternative = action.browserReserved ? action.webAlternative : null;
  /**
   * Records the pressed keys.
   * @param event Keydown on the recorder.
   */
  function onKeyDown(event: ReactKeyboardEvent<HTMLButtonElement>): void {
    event.preventDefault();
    event.stopPropagation();
    const native = event.nativeEvent;
    if (native.isComposing || MODIFIER_KEYS.has(event.key)) return;
    const plain =
      !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey;
    if (event.key === 'Escape') {
      setError(null);
      onRecording(false);
      return;
    }
    if (plain && (event.key === 'Delete' || event.key === 'Backspace')) {
      setError(null);
      onSet(null);
      onRecording(false);
      return;
    }
    const combo = comboFromEvent(native);
    if (!isAssignableCombo(combo)) {
      setError(
        t(
          '{{combo}} types text or has a fixed job. Hold Ctrl/Cmd or Alt, or use a function key.',
          {
            combo: comboLabel(combo, mac),
          }
        )
      );
      return;
    }
    if (isBrowserReservedCombo(combo)) {
      setError(
        t('The browser keeps {{combo}} for itself.', {
          combo: comboLabel(combo, mac),
        })
      );
      return;
    }
    setError(null);
    onSet(combo);
    onRecording(false);
  }
  return (
    <tr data-testid={`shortcut-${action.id}`} data-action-id={action.id}>
      <th scope="row" className={styles.title}>
        {title}
        {!available && (
          <span className="j-badge j-badge--unavailable">
            {t('Unavailable')}
          </span>
        )}
        {shortcut.overridden && (
          <span className="j-badge j-badge--course">{t('Changed')}</span>
        )}
        {available && warning && (
          <p className={styles.warning} role="status">
            {warning}
          </p>
        )}
        {alternative && (
          <p className={styles.note}>
            {action.combo !== null
              ? t(
                  'The browser keeps {{combo}}; the Terminal uses {{alternative}} here by default.',
                  {
                    combo: comboLabel(action.combo ?? '', mac),
                    alternative: comboLabel(alternative.combo, mac),
                  }
                )
              : t(
                  'The browser keeps {{combo}}; the Terminal uses {{alternative}} here.',
                  {
                    combo: comboLabel(action.combo ?? '', mac),
                    alternative: comboLabel(alternative.combo, mac),
                  }
                )}
          </p>
        )}
        {error && (
          <p className={styles.warning} role="alert">
            {error}
          </p>
        )}
      </th>
      <td className={styles.keys}>
        {recording ? (
          <button
            ref={recorder}
            type="button"
            className={`j-btn j-btn--sm ${styles.recorder}`}
            data-shortcut-recorder=""
            data-testid="shortcut-recorder"
            aria-label={t(
              'Press the new shortcut for {{title}}. Esc cancels, Delete clears.',
              {title}
            )}
            onKeyDown={onKeyDown}
            onBlur={() => void onRecording(false)}
          >
            {t('Press keys… (Esc cancels, Delete clears)')}
          </button>
        ) : shortcut.combo ? (
          <kbd>{comboLabel(shortcut.combo, mac)}</kbd>
        ) : (
          <span className="j-muted">{t('None')}</span>
        )}
      </td>
      <td className={styles.buttons}>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          disabled={!available || recording}
          aria-label={t('Change shortcut for {{title}}', {title})}
          onClick={() => {
            setError(null);
            onRecording(true);
          }}
        >
          {/* The shell catalog's `Change` key carries the price-change
              meaning, so this verb keeps its source text. */}
          Change
        </button>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--ghost"
          disabled={!shortcut.overridden}
          aria-label={t('Reset shortcut for {{title}}', {title})}
          onClick={onReset}
        >
          {t('Reset')}
        </button>
      </td>
    </tr>
  );
}

/**
 * Renders the keyboard shortcut settings while `runtime.keyboardSettings`
 * is set.
 * @return Dialog, or null while closed.
 */
export function KeyboardShortcutsDialog(): ReactElement | null {
  const runtime = useRuntime();
  const open = useStore(runtime.keyboardSettings);
  return open ? <ShortcutsDialog /> : null;
}

/**
 * Renders the open settings dialog.
 * @return Modal dialog.
 */
function ShortcutsDialog(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const overrides = useStore(runtime.keymap);
  const keymap = useMemo(
    () => resolveKeymap(overrides, undefined, runtime.keymapEnv),
    [overrides, runtime]
  );
  const [recording, setRecording] = useState<string | null>(null);
  const [filter, setFilter] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const mac = isMacPlatform();
  const commandTitles = useMemo(
    () => new Map(runtime.commands.list().map(c => [c.id, c.title])),
    [runtime]
  );
  useEffect(() => {
    search.current?.focus();
  }, []);
  const close = () => void runtime.keyboardSettings.set(false);
  const query = filter.trim().toLowerCase();
  const shown = keymap.shortcuts.filter(s => {
    if (!query) return true;
    // Match the title as displayed (the active locale) and its English
    // source; chord labels are key names and stay verbatim.
    return (
      t(s.action.title).toLowerCase().includes(query) ||
      s.action.title.toLowerCase().includes(query) ||
      (s.combo !== null &&
        comboLabel(s.combo, mac).toLowerCase().includes(query))
    );
  });
  const changed = Object.keys(overrides).length > 0;
  return (
    <div className="dialog-backdrop" onPointerDown={close}>
      <div
        className={`dialog ${styles.dialog}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby="keyboard-shortcuts-title"
        data-testid="keyboard-shortcuts"
        onPointerDown={event => void event.stopPropagation()}
        onKeyDown={event => {
          if (event.key === 'Escape' && !event.nativeEvent.isComposing) {
            event.stopPropagation();
            close();
          }
        }}
      >
        <header className="dialog__head">
          <h2 id="keyboard-shortcuts-title">{t('Keyboard shortcuts')}</h2>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
            aria-label={t('Close keyboard shortcuts')}
            onClick={close}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </header>
        <div className="dialog__body">
          <p className={styles.help}>
            {t(
              'Choose Change and press the new keys: Esc cancels, Delete leaves the action without a key. Changes save at once in this browser. Keys do nothing while you type in a field.'
            )}
          </p>
          {keymap.issues.length > 0 && (
            <div className="j-notice j-notice--warning" role="status">
              {keymap.issues.length === 1
                ? t(
                    '{{count}} saved shortcut was not valid and kept the default.',
                    {count: keymap.issues.length}
                  )
                : t(
                    '{{count}} saved shortcuts were not valid and kept the default.',
                    {count: keymap.issues.length}
                  )}
            </div>
          )}
          <label className="j-field">
            <span className="j-label">{t('Search shortcuts')}</span>
            <input
              ref={search}
              className="j-input"
              type="search"
              value={filter}
              onChange={event => void setFilter(event.target.value)}
            />
          </label>
          {DEFAULT_KEYMAP.categories.map(category => {
            const rows = shown.filter(s => s.action.category === category.id);
            if (rows.length === 0) return null;
            return (
              <section
                key={category.id}
                aria-labelledby={`keys-${category.id}`}
              >
                <h3 id={`keys-${category.id}`} className={styles.category}>
                  {t(category.title)}
                </h3>
                <table className={`j-table ${styles.table}`}>
                  <tbody>
                    {rows.map(shortcut => (
                      <ShortcutRow
                        key={shortcut.action.id}
                        shortcut={shortcut}
                        keymap={keymap}
                        commandTitles={commandTitles}
                        mac={mac}
                        recording={recording === shortcut.action.id}
                        onRecording={on =>
                          void setRecording(on ? shortcut.action.id : null)
                        }
                        onSet={combo =>
                          void runtime.keymap.update(current =>
                            setShortcut(current, shortcut.action.id, combo)
                          )
                        }
                        onReset={() =>
                          void runtime.keymap.update(current =>
                            resetShortcut(current, shortcut.action.id)
                          )
                        }
                      />
                    ))}
                  </tbody>
                </table>
              </section>
            );
          })}
          <section aria-labelledby="keys-fixed">
            <h3 id="keys-fixed" className={styles.category}>
              {t('Fixed Terminal keys')}
            </h3>
            <table className={`j-table ${styles.table}`}>
              <tbody>
                {Object.entries(TERMINAL_HOTKEYS).map(([combo, id]) => (
                  <tr key={combo}>
                    <th scope="row" className={styles.title}>
                      {t(commandTitles.get(id) ?? id)}
                    </th>
                    <td className={styles.keys}>
                      <kbd>{comboLabel(combo, mac)}</kbd>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
          <div className="dialog__foot">
            <button
              type="button"
              className="j-btn"
              disabled={!changed}
              onClick={() => void runtime.keymap.set({})}
            >
              {t('Reset all')}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
