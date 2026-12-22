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
import {translate} from '@joseph/i18n';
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
      aria-label={translate('Alert lines', 'features-other')}
      data-testid="alert-line-style"
    >
      <legend className="j-label">
        {translate('Alert lines on the chart', 'features-other')}
      </legend>
      <label className="j-check">
        <input
          type="checkbox"
          checked={lines.visible}
          onChange={e => void set({visible: e.target.checked})}
        />
        {translate(
          'Show price alerts as lines with tags on the price scale',
          'features-other'
        )}
      </label>
      <div className={styles.soundRow}>
        <label className="j-field">
          <span className="j-label">
            {translate('Colour', 'features-other')}
          </span>
          <input
            type="color"
            className="j-input"
            aria-label={translate('Alert line colour', 'features-other')}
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
            {translate('Theme colour', 'features-other')}
          </button>
        )}
        <label className="j-field">
          <span className="j-label">
            {translate('Style', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Alert line style', 'features-other')}
            value={lines.lineStyle}
            onChange={e =>
              void set({lineStyle: e.target.value as OverlayLineStyle})
            }
          >
            {LINE_STYLES.map(([value, label]) => (
              <option key={value} value={value}>
                {translate(label, 'features-other')}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">
            {translate('Width', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Alert line width', 'features-other')}
            value={lines.lineWidth}
            onChange={e =>
              void set({
                lineWidth: Number(e.target.value) as OverlayLineWidth,
              })
            }
          >
            {[1, 2, 3, 4].map(width => (
              <option key={width} value={width}>
                {translate('{{width}} px', 'features-other', {width})}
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
      aria-label={translate('In-app alerts', 'features-other')}
      data-testid="alert-sound-settings"
    >
      <h3 className="j-label">{translate('In the app', 'features-other')}</h3>
      <label className="j-check">
        <input
          type="checkbox"
          checked={settings.popups}
          onChange={e => void update({popups: e.target.checked})}
        />
        {translate(
          'Show a card at the top right when an alert fires',
          'features-other'
        )}
      </label>
      <label className="j-check">
        <input
          type="checkbox"
          checked={settings.sound}
          onChange={e => void update({sound: e.target.checked})}
        />
        {translate(
          'Play a sound when an alert fires (works while this window is open)',
          'features-other'
        )}
      </label>
      <div className={styles.soundRow}>
        <label className="j-field">
          <span className="j-label">{translate('Tone', 'features-other')}</span>
          <select
            className="j-select"
            data-testid="alert-default-tone"
            value={settings.defaults.tone}
            onChange={e => void setDefaults({tone: e.target.value as Tone})}
          >
            {TONES.map(tone => (
              <option key={tone} value={tone}>
                {translate(TONE_NAMES[tone], 'features-other')}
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
          {translate('Play', 'features-other')}
        </button>
        <label className="j-field">
          <span className="j-label">
            {translate('Repeat', 'features-other')}
          </span>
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
            {translate('Volume {{pct}}%', 'features-other', {
              pct: Math.round(settings.defaults.volume * 100),
            })}
          </span>
          <input
            type="range"
            min={0}
            max={100}
            step={5}
            aria-label={translate('Alert volume', 'features-other')}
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
          {translate('Mute for now', 'features-other')}
        </label>
      </div>
      <p className={styles.hint}>
        {translate(
          'Each alert can use its own tone and repeat (Sound in the alert dialog). With the app closed, your device notifications sound instead; their Stop button silences a ringing alert.',
          'features-other'
        )}
      </p>
      <AlertLineStyleEditor runtime={runtime} />
    </section>
  );
}
