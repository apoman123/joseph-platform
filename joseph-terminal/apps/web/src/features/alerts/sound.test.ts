/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for the alert sound engine. */

import {describe, expect, it, vi} from 'vitest';
import {
  AlertSoundPlayer,
  DEFAULT_SOUND,
  REPEATS,
  TONES,
  clampRepeat,
  isTone,
  renderTone,
  repeatLabel,
  soundFor,
  toneGap,
  type AudioOut,
  type Timers,
} from './sound';

/**
 * Builds a fake audio output and timers driven by the test.
 * @return The output, what it played, the timers, `finish` (ends the tone
 *     playing now) and the pending timers.
 */
function fakes() {
  const played: Array<{length: number; stopped: boolean}> = [];
  const out: AudioOut = {
    currentTime: 0,
    sampleRate: 8000,
    play(samples) {
      const entry = {length: samples.length, stopped: false};
      played.push(entry);
      return () => void (entry.stopped = true);
    },
    resume: vi.fn(),
  };
  const pending = new Map<number, () => void>();
  let next = 0;
  const timers: Timers = {
    set(fn) {
      next += 1;
      pending.set(next, fn);
      return next;
    },
    clear(handle) {
      pending.delete(handle as number);
    },
  };
  /**
   * Ends the tone playing now (runs the pending repeat timer).
   * @throws `Error` when nothing is playing.
   */
  const finish = () => {
    const [entry] = [...pending];
    if (!entry) throw new Error('nothing is playing');
    pending.delete(entry[0]);
    entry[1]();
  };
  return {out, played, timers, finish, pending};
}

describe('tones', () => {
  it('renders each of the six tones with its length and loudness', () => {
    expect(TONES).toHaveLength(6);
    const lengths = Object.fromEntries(
      TONES.map(tone => [tone, renderTone(tone, 1, 1000).length])
    );
    expect(lengths).toEqual({
      chime: 1600,
      marimba: 1000,
      harp: 1900,
      ping: 550,
      beep: 420,
      alarm: 1300,
    });
    for (const tone of TONES) {
      const loud = renderTone(tone, 1, 8000);
      const peak = Math.max(...loud.map(Math.abs));
      expect(peak).toBeCloseTo(0.9, 5);
      // Loudness follows the square of the volume.
      const half = renderTone(tone, 0.5, 8000);
      expect(Math.max(...half.map(Math.abs))).toBeCloseTo(0.225, 5);
      expect(Math.max(...renderTone(tone, 0, 8000).map(Math.abs))).toBe(0);
      expect(toneGap(tone)).toBeGreaterThan(0);
    }
  });

  it('describes and clamps repeats', () => {
    expect(REPEATS.map(repeatLabel)).toEqual([
      'Until I stop it',
      'Once',
      '2 times',
      '3 times',
      '5 times',
      '10 times',
    ]);
    expect(clampRepeat(500)).toBe(100);
    expect(clampRepeat(-3)).toBe(0);
    expect(clampRepeat('x', 2)).toBe(2);
    expect(isTone('harp')).toBe(true);
    expect(isTone('gong')).toBe(false);
  });

  it("uses an alert's own tone and repeat over the defaults", () => {
    expect(soundFor(DEFAULT_SOUND, null)).toEqual(DEFAULT_SOUND);
    expect(soundFor(DEFAULT_SOUND, {tone: 'alarm', repeat: 3})).toEqual({
      tone: 'alarm',
      repeat: 3,
      volume: 0.8,
    });
    expect(soundFor(DEFAULT_SOUND, {tone: 'nope', repeat: null}).tone).toBe(
      'chime'
    );
  });
});

describe('AlertSoundPlayer', () => {
  it('repeats a ring the asked number of times', () => {
    const {out, played, timers, finish, pending} = fakes();
    const player = new AlertSoundPlayer(() => out, timers);
    player.ring('a', {tone: 'ping', repeat: 2, volume: 1});
    expect(played).toHaveLength(1);
    expect(player.isRinging('a')).toBe(true);
    finish();
    expect(played).toHaveLength(2);
    finish();
    expect(player.isRinging('a')).toBe(false);
    expect(pending.size).toBe(0);
  });

  it('rings until stopped, and stopping cuts the tone', () => {
    const {out, played, timers, finish} = fakes();
    const player = new AlertSoundPlayer(() => out, timers);
    const changes = vi.fn();
    player.subscribe(changes);
    player.ring('a', {tone: 'beep', repeat: 0, volume: 1});
    for (let i = 0; i < 5; i++) {
      finish();
    }
    expect(played).toHaveLength(6);
    player.stop('a');
    expect(played.at(-1)?.stopped).toBe(true);
    expect(player.isRinging('a')).toBe(false);
    expect(changes).toHaveBeenCalled();
  });

  it('plays the newest ring, then the one before', () => {
    const {out, played, timers} = fakes();
    const player = new AlertSoundPlayer(() => out, timers);
    player.ring('old', {tone: 'chime', repeat: 0, volume: 1});
    player.ring('new', {tone: 'ping', repeat: 0, volume: 1});
    expect(played).toHaveLength(2);
    expect(played[0]?.stopped).toBe(true);
    expect(played[1]?.length).toBe(renderTone('ping', 1, 8000).length);
    player.stop('new');
    expect(played).toHaveLength(3);
    expect(played[2]?.length).toBe(renderTone('chime', 1, 8000).length);
    player.stopAll();
    expect(player.isRinging('old')).toBe(false);
  });

  it('stays silent while muted and previews once', () => {
    const {out, played, timers, finish} = fakes();
    const player = new AlertSoundPlayer(() => out, timers);
    player.ring('a', {tone: 'harp', repeat: 0, volume: 1});
    player.setMuted(true);
    expect(player.isMuted()).toBe(true);
    expect(player.isRinging('a')).toBe(false);
    player.ring('b', {tone: 'harp', repeat: 0, volume: 1});
    expect(played).toHaveLength(1);
    player.setMuted(false);
    player.preview({tone: 'marimba', repeat: 0, volume: 0.5});
    expect(played).toHaveLength(2);
    finish();
    expect(played).toHaveLength(2);
    player.unlock();
    expect(out.resume).toHaveBeenCalled();
  });

  it('drops rings without audio output', () => {
    const player = new AlertSoundPlayer(() => null);
    player.ring('a', {tone: 'ping', repeat: 0, volume: 1});
    expect(player.isRinging('a')).toBe(false);
  });
});
