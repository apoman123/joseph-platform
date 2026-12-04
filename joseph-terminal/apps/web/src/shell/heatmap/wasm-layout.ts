/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Optional same-origin Rust/Wasm heatmap renderer. */

'use client';
import {useEffect, useState} from 'react';
import type {TerminalWasmModule} from './tile-types';

let pending: Promise<TerminalWasmModule | undefined> | undefined;

/**
 * Loads the same-origin assets once and returns the instantiated renderer.
 * @return Rust renderer, or undefined if the optional assets cannot load.
 */
function loadHeatmapWasm(): Promise<TerminalWasmModule | undefined> {
  const url = '/rust-terminal/terminal_web.js';
  pending ??= (
    import(
      /* webpackIgnore: true */ /* turbopackIgnore: true */ url
    ) as Promise<TerminalWasmModule>
  )
    .then(async module => {
      await module.default();
      return module;
    })
    .catch(() => {
      pending = undefined;
      return undefined;
    });
  return pending;
}

/**
 * Resolves the Rust geometry and tile renderer for enabled builds.
 * @return Renderer after loading. Undefined uses the terminal's local layout.
 */
export function useHeatmapWasm(): TerminalWasmModule | undefined {
  const [renderer, setRenderer] = useState<TerminalWasmModule>();
  useEffect(() => {
    if (process.env.NEXT_PUBLIC_RUST_HEATMAP !== '1') return undefined;
    let active = true;
    void loadHeatmapWasm().then(module => {
      if (active) setRenderer(module);
    });
    return () => {
      active = false;
    };
  }, []);
  return renderer;
}
