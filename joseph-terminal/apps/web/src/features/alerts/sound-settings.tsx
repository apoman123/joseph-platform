/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Settings → Notifications, the in-app part: the pop-up card,
 * the alert sound (tone with a Play preview, repeat, volume) and the look
 * of alert lines on the chart. `AlertLineStyleEditor` is self-contained so
 * the chart settings can host it too.
 */

'use client';
import type {OverlayLineStyle, OverlayLineWidth} from '@joseph/chart-core';
import type {ReactNode} from 'react';
import {useStore} from '../../shell/react-bindings';
import type {AlertLineStyle} from './alert-lines';
import type {AlertsRuntime} from './alerts-runtime';
import styles from './alerts.module.css';
import {REPEATS, TONES, TONE_NAMES, repeatLabel, type Tone} from './sound';

/** Props of the settings parts. */
export interface AlertSettingsProps {
  /** Alerts runtime (settings store and player). */
  runtime: AlertsRuntime;
}

/** Line styles with their labels. */
const LINE_STYLES: ReadonlyArray<[OverlayLineStyle, string]> = [
  ['solid', 'Solid'],
  ['dashed', 'Dashed'],
  ['dotted', 'Dotted'],
];

/**
 * Edits the look of alert lines: shown or not, colour, dash and width.
 * @param props Alerts runtime.
 * @return Fieldset element.
 */
export function AlertLineStyleEditor({runtime}: AlertSettingsProps): ReactNode {
  const settings = useStore(runtime.settings);
  const lines = settings.lines;
  const set = (patch: Partial<AlertLineStyle>) =>
    void runtime.settings.update(s => ({...s, lines: {...s.lines, ...patch}}));
  return (
    <fieldset
      className={styles.destinations}
      aria-label="Alert lines"
      data-testid="alert-line-style"
    >
      <legend className="j-label">Alert lines on the chart</legend>
      <label className="j-check">
        <input
          type="checkbox"
          checked={lines.visible}
          onChange={e => void set({visible: e.target.checked})}
        />
        Show price alerts as lines with tags on the price scale
      </label>
      <div className={styles.soundRow}>
        <label className="j-field">
          <span className="j-label">Colour</span>
          <input
            type="color"
            className="j-input"
            aria-label="Alert line colour"
            value={lines.color ?? '#f0b429'}
            onChange={e => void set({color: e.target.value})}
          />
        </label>
        {lines.color && (
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost"
            onClick={() => void set({color: null})}
          >
            Theme colour
          </button>
        )}
        <label className="j-field">
          <span className="j-label">Style</span>
          <select
            className="j-select"
            aria-label="Alert line style"
            value={lines.lineStyle}
            onChange={e =>
              void set({lineStyle: e.target.value as OverlayLineStyle})
            }
          >
            {LINE_STYLES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">Width</span>
          <select
            className="j-select"
            aria-label="Alert line width"
            value={lines.lineWidth}
            onChange={e =>
              void set({
                lineWidth: Number(e.target.value) as OverlayLineWidth,
              })
            }
          >
            {[1, 2, 3, 4].map(width => (
              <option key={width} value={width}>
                {width} px
              </option>
            ))}
          </select>
        </label>
      </div>
    </fieldset>
  );
}

/**
 * Renders the in-app notification settings.
 * @param props Alerts runtime.
 * @return Section element.
 */
export function AlertSoundSettings({runtime}: AlertSettingsProps): ReactNode {
  const settings = useStore(runtime.settings);
  const muted = useStore(runtime.muted);
  const update = (patch: Partial<typeof settings>) =>
    void runtime.settings.update(s => ({...s, ...patch}));
  const setDefaults = (patch: Partial<typeof settings.defaults>) =>
    void runtime.settings.update(s => ({
      ...s,
      defaults: {...s.defaults, ...patch},
    }));
  return (
    <section
      className={styles.soundSettings}
      aria-label="In-app alerts"
      data-testid="alert-sound-settings"
    >
      <h3 className="j-label">In the app</h3>
      <label className="j-check">
        <input
          type="checkbox"
          checked={settings.popups}
          onChange={e => void update({popups: e.target.checked})}
        />
        Show a card at the top right when an alert fires
      </label>
      <label className="j-check">
        <input
          type="checkbox"
          checked={settings.sound}
          onChange={e => void update({sound: e.target.checked})}
        />
        Play a sound when an alert fires (works while this window is open)
      </label>
      <div className={styles.soundRow}>
        <label className="j-field">
          <span className="j-label">Tone</span>
          <select
            className="j-select"
            data-testid="alert-default-tone"
            value={settings.defaults.tone}
            onChange={e => void setDefaults({tone: e.target.value as Tone})}
          >
            {TONES.map(tone => (
              <option key={tone} value={tone}>
                {TONE_NAMES[tone]}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          className="j-btn j-btn--sm"
          data-testid="alert-default-play"
          onClick={() => void runtime.player.preview(settings.defaults)}
        >
          Play
        </button>
        <label className="j-field">
          <span className="j-label">Repeat</span>
          <select
            className="j-select"
            data-testid="alert-default-repeat"
            value={settings.defaults.repeat}
            onChange={e => void setDefaults({repeat: Number(e.target.value)})}
          >
            {REPEATS.map(n => (
              <option key={n} value={n}>
                {repeatLabel(n)}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">
            Volume {Math.round(settings.defaults.volume * 100)}%
          </span>
          <input
            type="range"
            min={0}
            max={100}
            step={5}
            aria-label="Alert volume"
            value={Math.round(settings.defaults.volume * 100)}
            onChange={e =>
              void setDefaults({volume: Number(e.target.value) / 100})
            }
          />
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={muted}
            onChange={e => void runtime.player.setMuted(e.target.checked)}
          />
          Mute for now
        </label>
      </div>
      <p className={styles.hint}>
        Each alert can use its own tone and repeat (Sound in the alert dialog).
        With the app closed, your device notifications sound instead; their Stop
        button silences a ringing alert.
      </p>
      <AlertLineStyleEditor runtime={runtime} />
    </section>
  );
}
