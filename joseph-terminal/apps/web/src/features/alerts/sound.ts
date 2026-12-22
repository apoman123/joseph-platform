/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT

/**
 * @fileoverview Alert sounds: six tones synthesized in the page (three
 * calm, three plain), with a repeat count ("until I stop it" by default),
 * a volume and an optional tone and repeat per alert.
 *
 * Ported from OpenTern `crates/app/src/sound.rs` at commit
 * 3b1e4d7c026f587837fbf769f6d52d188d778bd6. The tones (notes, partials,
 * envelopes, gaps) and the loudness curve are OpenTern's; what changed:
 * samples are rendered into a Web Audio buffer instead of a WAV file for a
 * system player, and one `AlertSoundPlayer` per page plays rings keyed by
 * the fired alert (the newest ring sounds; stopping or muting a ring, or
 * all of them, cuts the tone playing now).
 */

import {translate} from '@joseph/i18n';

/** Sample rate the tones are rendered at. */
export const SAMPLE_RATE = 44_100;

/** The six tones, in the settings' order. */
export const TONES = [
  'chime',
  'marimba',
  'harp',
  'ping',
  'beep',
  'alarm',
] as const;

/** A tone. */
export type Tone = (typeof TONES)[number];

/** Display names of the tones. */
export const TONE_NAMES: Readonly<Record<Tone, string>> = {
  chime: 'Chime',
  marimba: 'Marimba',
  harp: 'Harp',
  ping: 'Ping',
  beep: 'Beep',
  alarm: 'Alarm',
};

/** Repeat choices: 0 plays until stopped, else that many times. */
export const REPEATS: readonly number[] = [0, 1, 2, 3, 5, 10];

/** Most plays a repeat count may ask for. */
const MAX_REPEAT = 100;

/** How an alert sounds. */
export interface SoundSpec {
  /** Tone. */
  tone: Tone;
  /** Plays: 0 until stopped, else 1–100. */
  repeat: number;
  /** Volume, 0–1. */
  volume: number;
}

/** Settings → Notifications defaults: Chime, until stopped, 80 %. */
export const DEFAULT_SOUND: SoundSpec = {tone: 'chime', repeat: 0, volume: 0.8};

/**
 * Returns whether a value is a tone key.
 * @param value Any value.
 * @return True for one of `TONES`.
 */
export function isTone(value: unknown): value is Tone {
  return (
    typeof value === 'string' && (TONES as readonly string[]).includes(value)
  );
}

/**
 * Describes a repeat count.
 * @param repeat Plays; 0 until stopped.
 * @return `Until I stop it`, `Once` or `N times`.
 */
export function repeatLabel(repeat: number): string {
  if (repeat <= 0) return translate('Until I stop it', 'features-other');
  if (repeat === 1) return translate('Once', 'features-other');
  return translate('{{count}} times', 'features-other', {count: repeat});
}

/**
 * Clamps a stored repeat count.
 * @param value Any value.
 * @param fallback Returned for non-numbers.
 * @return 0 (until stopped) or 1–100.
 */
export function clampRepeat(value: unknown, fallback = 0): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.max(0, Math.min(MAX_REPEAT, Math.floor(value)));
}

/**
 * Returns an alert's sound: its own tone and repeat where it has them.
 * @param defaults The user's default sound.
 * @param own The alert's `sound` field, if any.
 * @return Sound to play.
 */
export function soundFor(
  defaults: SoundSpec,
  own: {tone?: string | null; repeat?: number | null} | null | undefined
): SoundSpec {
  return {
    tone: isTone(own?.tone) ? own.tone : defaults.tone,
    repeat: own?.repeat != null ? clampRepeat(own.repeat) : defaults.repeat,
    volume: defaults.volume,
  };
}

/**
 * Pause before a tone plays again, in seconds.
 * @param tone Tone.
 * @return Gap.
 */
export function toneGap(tone: Tone): number {
  switch (tone) {
    case 'chime':
    case 'marimba':
    case 'harp':
      return 0.9;
    case 'ping':
      return 0.7;
    case 'beep':
      return 0.6;
    case 'alarm':
    default:
      return 0.3;
  }
}

/** Length of each tone in seconds. */
const TONE_LENGTH: Readonly<Record<Tone, number>> = {
  chime: 1.6,
  marimba: 1.0,
  harp: 1.9,
  ping: 0.55,
  beep: 0.42,
  alarm: 1.3,
};

/** Overtones `(ratio, level)`. */
type Partials = ReadonlyArray<readonly [number, number]>;

/**
 * Adds a struck note: a quick attack, then an exponential fade, with
 * overtones; higher overtones die away faster, as on a struck bar.
 * @param buf Samples.
 * @param rate Sample rate.
 * @param at Start in seconds.
 * @param freq Fundamental in Hz.
 * @param len Length in seconds.
 * @param decay Fade rate.
 * @param partials Overtones.
 */
function note(
  buf: Float32Array,
  rate: number,
  at: number,
  freq: number,
  len: number,
  decay: number,
  partials: Partials
): void {
  const start = Math.floor(at * rate);
  const n = Math.floor(len * rate);
  for (let i = 0; i < n && start + i < buf.length; i++) {
    const t = i / rate;
    const attack = Math.min(t / 0.006, 1);
    // The last 30 ms fade to nothing, so a cut never clicks.
    const tail = Math.min(Math.max((len - t) / 0.03, 0), 1);
    const env = attack * tail * Math.exp(-decay * t);
    let v = 0;
    partials.forEach(([ratio, level], k) => {
      const fade = Math.exp(-(decay * k * 0.8) * t);
      v += level * fade * Math.sin(2 * Math.PI * freq * ratio * t);
    });
    buf[start + i] = (buf[start + i] ?? 0) + v * env;
  }
}

/**
 * Adds a plain beep: flat, with soft edges.
 * @param buf Samples.
 * @param rate Sample rate.
 * @param at Start in seconds.
 * @param freq Frequency in Hz.
 * @param len Length in seconds.
 */
function beep(
  buf: Float32Array,
  rate: number,
  at: number,
  freq: number,
  len: number
): void {
  const start = Math.floor(at * rate);
  const n = Math.floor(len * rate);
  for (let i = 0; i < n && start + i < buf.length; i++) {
    const t = i / rate;
    const edge = Math.min(
      Math.max(Math.min(t / 0.008, (len - t) / 0.008), 0),
      1
    );
    const w = 2 * Math.PI * freq * t;
    buf[start + i] =
      (buf[start + i] ?? 0) +
      edge * (Math.sin(w) + 0.18 * Math.sin(3 * w) + 0.06 * Math.sin(5 * w));
  }
}

/**
 * Renders a tone at a volume.
 * @param tone Tone.
 * @param volume 0–1; loudness follows its square, as ears hear it.
 * @param rate Sample rate.
 * @return Mono samples in -1..1 (peak 0.9 at full volume).
 */
export function renderTone(
  tone: Tone,
  volume: number,
  rate = SAMPLE_RATE
): Float32Array {
  const b = new Float32Array(Math.floor(TONE_LENGTH[tone] * rate));
  const bell: Partials = [
    [1.0, 1.0],
    [2.76, 0.22],
    [5.4, 0.07],
  ];
  const bar: Partials = [
    [1.0, 1.0],
    [4.0, 0.16],
    [10.0, 0.03],
  ];
  const string: Partials = [
    [1.0, 1.0],
    [2.0, 0.38],
    [3.0, 0.14],
    [4.0, 0.05],
  ];
  switch (tone) {
    case 'chime':
      // Two soft bell notes, falling.
      note(b, rate, 0, 1318.5, 1.25, 2.6, bell);
      note(b, rate, 0.3, 987.8, 1.3, 2.6, bell);
      break;
    case 'marimba':
      // Three wooden notes, rising.
      [523.25, 659.25, 783.99].forEach(
        (f, k) => void note(b, rate, k * 0.16, f, 0.62, 7.0, bar)
      );
      break;
    case 'harp':
      // A slow plucked arpeggio.
      [392.0, 493.88, 587.33, 783.99].forEach(
        (f, k) => void note(b, rate, k * 0.13, f, 1.45, 3.0, string)
      );
      break;
    case 'ping':
      note(b, rate, 0, 1760.0, 0.55, 8.5, [
        [1.0, 1.0],
        [2.0, 0.08],
      ]);
      break;
    case 'beep':
      beep(b, rate, 0, 880.0, 0.13);
      beep(b, rate, 0.24, 880.0, 0.13);
      break;
    case 'alarm':
    default:
      // An alarm clock: two bursts of four.
      for (let burst = 0; burst < 2; burst++) {
        for (let k = 0; k < 4; k++) {
          beep(b, rate, burst * 0.68 + k * 0.14, 1000.0, 0.08);
        }
      }
      break;
  }
  let peak = 1e-6;
  for (const v of b) {
    peak = Math.max(peak, Math.abs(v));
  }
  const level = Math.min(Math.max(volume, 0), 1);
  const gain = (0.9 * level * level) / peak;
  for (let i = 0; i < b.length; i++) {
    b[i] = (b[i] ?? 0) * gain;
  }
  return b;
}

/** The parts of Web Audio the player uses (a fake in tests). */
export interface AudioOut {
  /** Current time in seconds. */
  readonly currentTime: number;
  /** Sample rate. */
  readonly sampleRate: number;
  /**
   * Plays samples now.
   * @param samples Mono samples.
   * @return Stops the sound early.
   */
  play(samples: Float32Array): () => void;
  /** Resumes a context the browser suspended until a user gesture. */
  resume(): void;
}

/**
 * Wraps a Web Audio context.
 * @param context Audio context.
 * @return Audio output.
 */
export function webAudioOut(context: AudioContext): AudioOut {
  return {
    get currentTime() {
      return context.currentTime;
    },
    get sampleRate() {
      return context.sampleRate;
    },
    play(samples) {
      const buffer = context.createBuffer(
        1,
        samples.length,
        context.sampleRate
      );
      buffer.getChannelData(0).set(samples);
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.start();
      return () => {
        try {
          source.stop();
        } catch {
          // Already ended.
        }
      };
    },
    resume() {
      void context.resume().catch(() => undefined);
    },
  };
}

/** A ring: a fired alert's sound, until it ends or is stopped. */
interface Ring {
  /** Alert key (signal id). */
  key: string;
  /** Sound. */
  spec: SoundSpec;
  /** Plays left; null until stopped. */
  left: number | null;
}

/** Timer functions (fakes in tests). */
export interface Timers {
  /**
   * Calls a function after a delay.
   * @param fn Function.
   * @param ms Delay.
   * @return Handle.
   */
  set(fn: () => void, ms: number): unknown;
  /**
   * Cancels a call.
   * @param handle Handle from `set`.
   */
  clear(handle: unknown): void;
}

/** Browser timers. */
const BROWSER_TIMERS: Timers = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: handle => void clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/**
 * Plays alert rings. The newest ring sounds; when it ends (its plays are
 * done) or is stopped, the newest remaining ring sounds. Muting stops
 * every ring and keeps new ones silent until unmuted.
 */
export class AlertSoundPlayer {
  private readonly rings: Ring[] = [];
  private cut: (() => void) | null = null;
  private timer: unknown = null;
  private current: string | null = null;
  private muted = false;
  private readonly listeners = new Set<() => void>();
  private tones = new Map<string, Float32Array>();

  /**
   * Creates a player.
   * @param out Audio output, made on first use (null: no audio here).
   * @param timers Timer functions.
   */
  constructor(
    private readonly out: () => AudioOut | null,
    private readonly timers: Timers = BROWSER_TIMERS
  ) {}

  /**
   * Starts ringing for an alert; a key already ringing is restarted.
   * @param key Alert key.
   * @param spec Sound.
   */
  ring(key: string, spec: SoundSpec): void {
    this.remove(key);
    if (this.muted) return;
    this.rings.push({
      key,
      spec,
      left: spec.repeat > 0 ? clampRepeat(spec.repeat) : null,
    });
    this.next();
  }

  /**
   * Plays a tone once (the settings' preview), cutting any ring.
   * @param spec Sound; its repeat is ignored.
   */
  preview(spec: SoundSpec): void {
    this.ring('\u0000preview', {...spec, repeat: 1});
  }

  /**
   * Stops one alert's ring.
   * @param key Alert key.
   */
  stop(key: string): void {
    this.remove(key);
    if (this.current === key) {
      this.halt();
      this.next();
    }
    this.changed();
  }

  /** Stops every ring. */
  stopAll(): void {
    this.rings.splice(0);
    this.halt();
    this.changed();
  }

  /**
   * Mutes (stopping every ring) or unmutes.
   * @param muted Whether new rings stay silent.
   */
  setMuted(muted: boolean): void {
    this.muted = muted;
    if (muted) this.stopAll();
    this.changed();
  }

  /**
   * Returns whether the player is muted.
   * @return True while muted.
   */
  isMuted(): boolean {
    return this.muted;
  }

  /**
   * Returns whether an alert is ringing (playing or waiting to).
   * @param key Alert key.
   * @return True while it has a ring.
   */
  isRinging(key: string): boolean {
    return this.rings.some(r => r.key === key);
  }

  /**
   * Observes ring changes.
   * @param listener Called after a ring starts, ends or is stopped.
   * @return Removes the listener.
   */
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /** Resumes audio after a user gesture (browsers start it suspended). */
  unlock(): void {
    this.out()?.resume();
  }

  /**
   * Drops a ring.
   * @param key Alert key.
   */
  private remove(key: string): void {
    const index = this.rings.findIndex(r => r.key === key);
    if (index >= 0) this.rings.splice(index, 1);
  }

  /** Cuts the tone playing now and its pending repeat. */
  private halt(): void {
    this.cut?.();
    this.cut = null;
    if (this.timer !== null) this.timers.clear(this.timer);
    this.timer = null;
    this.current = null;
  }

  /** Plays the newest ring, if any. */
  private next(): void {
    this.halt();
    const ring = this.rings.at(-1);
    if (!ring) {
      this.changed();
      return;
    }
    const out = this.out();
    if (!out) {
      this.rings.splice(0);
      this.changed();
      return;
    }
    out.resume();
    const id = `${ring.spec.tone}:${ring.spec.volume}:${out.sampleRate}`;
    let samples = this.tones.get(id);
    if (!samples) {
      samples = renderTone(ring.spec.tone, ring.spec.volume, out.sampleRate);
      // A few tones at a few volumes: keep the last eight.
      if (this.tones.size >= 8) this.tones = new Map();
      this.tones.set(id, samples);
    }
    this.current = ring.key;
    this.cut = out.play(samples);
    const seconds = samples.length / out.sampleRate + toneGap(ring.spec.tone);
    this.timer = this.timers.set(() => {
      this.timer = null;
      if (ring.left !== null) ring.left -= 1;
      if (ring.left !== null && ring.left <= 0) this.remove(ring.key);
      this.next();
    }, seconds * 1000);
    this.changed();
  }

  /** Tells listeners. */
  private changed(): void {
    for (const listener of [...this.listeners]) {
      listener();
    }
  }
}
