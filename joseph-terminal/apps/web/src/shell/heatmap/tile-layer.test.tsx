/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The heatmap tile layer: the Rust/Wasm layer when it mounts
 * and updates, and the React tiles when it is missing or throws.
 */

import {render, screen} from '@testing-library/react';
import {describe, expect, it, vi} from 'vitest';
import {HeatmapTileLayer} from './tile-layer';
import type {
  TerminalWasmModule,
  TilePresentation,
  WasmTileLayer,
} from './tile-types';

/** One chartable tile. */
const TILE: TilePresentation = {
  key: 'acme',
  position: 0,
  x: 0,
  y: 0,
  width: 120,
  height: 80,
  fill: '#2e7d32',
  ink: '#ffffff',
  label: 'ACME +1.20%, Acme Corp',
  chartable: true,
  tabbable: true,
  title: 'ACME',
  titleSize: 14,
  value: '+1.20%',
  valueSize: 12,
  letter: 'A',
  badge: 0,
};

/**
 * Builds a fake Wasm module around a tile layer.
 * @param mount Mount implementation.
 * @return Module with the given mount.
 */
function fakeWasm(mount: () => WasmTileLayer): TerminalWasmModule {
  return {
    default: () => Promise.resolve(undefined),
    treemap_layout: () => new Float64Array(),
    mount_heatmap_tiles: mount,
  };
}

/**
 * Finds the element hosting the Wasm layer.
 * @param container Rendered container.
 * @return Host element.
 */
function host(container: HTMLElement): Element | null {
  return container.firstElementChild;
}

describe('HeatmapTileLayer', () => {
  it('renders React tiles without a Wasm module', () => {
    const {container} = render(
      <HeatmapTileLayer tiles={[TILE]} wasm={undefined} />
    );
    expect(screen.getByRole('button', {name: /^ACME/})).toBeInTheDocument();
    expect(host(container)).not.toHaveAttribute('data-heatmap-tiles');
  });

  it('hands the tiles to a mounted Wasm layer and frees it on unmount', () => {
    const layer = {update: vi.fn(), free: vi.fn()};
    const {container, unmount} = render(
      <HeatmapTileLayer tiles={[TILE]} wasm={fakeWasm(() => layer)} />
    );
    expect(layer.update).toHaveBeenCalledWith([TILE]);
    expect(host(container)).toHaveAttribute('data-heatmap-tiles', 'leptos');
    expect(screen.queryByRole('button')).toBeNull();
    unmount();
    expect(layer.free).toHaveBeenCalledTimes(1);
  });

  it('falls back to React tiles when mounting throws', () => {
    const {container} = render(
      <HeatmapTileLayer
        tiles={[TILE]}
        wasm={fakeWasm(() => {
          throw new Error('mount failed');
        })}
      />
    );
    expect(screen.getByRole('button', {name: /^ACME/})).toBeInTheDocument();
    expect(host(container)).not.toHaveAttribute('data-heatmap-tiles');
  });

  it('falls back to React tiles and frees the layer when an update throws', () => {
    const layer = {
      update: vi.fn(() => {
        throw new Error('update failed');
      }),
      free: vi.fn(() => {
        throw new Error('free failed too');
      }),
    };
    const {container, unmount} = render(
      <HeatmapTileLayer tiles={[TILE]} wasm={fakeWasm(() => layer)} />
    );
    expect(screen.getByRole('button', {name: /^ACME/})).toBeInTheDocument();
    expect(host(container)).not.toHaveAttribute('data-heatmap-tiles');
    expect(layer.free).toHaveBeenCalledTimes(1);
    unmount();
    // The failed layer is released once, not again on unmount.
    expect(layer.free).toHaveBeenCalledTimes(1);
  });
});
