/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Owns the mounted Leptos layer and the legacy tile rendering. */

'use client';
import {useLayoutEffect, useRef, useState, type ReactElement} from 'react';
import styles from './heatmap.module.css';
import type {TerminalWasmModule, WasmTileLayer} from './wasm-layout';

/** Layout and accessibility data shared by the two tile renderers. */
export interface TilePresentation {
  /** Stable tile key for retaining existing DOM nodes. */
  key: string;
  /** Index used for delegated chart and pointer events. */
  position: number;
  /** Left edge in CSS pixels. */
  x: number;
  /** Top edge in CSS pixels. */
  y: number;
  /** Rectangle width in CSS pixels. */
  width: number;
  /** Rectangle height in CSS pixels. */
  height: number;
  /** Background color. */
  fill: string;
  /** Text foreground color. */
  ink: string;
  /** Accessible name, or null for a hidden tile. */
  label: string | null;
  /** Whether the instrument opens a chart. */
  chartable: boolean;
  /** Whether the tile is the first available keyboard entry point. */
  tabbable: boolean;
  /** Display title, or null when omitted. */
  title: string | null;
  /** Title font size in CSS pixels. */
  titleSize: number;
  /** Display value, or null when omitted. */
  value: string | null;
  /** Value font size in CSS pixels. */
  valueSize: number;
  /** Letter to display when the badge is visible. */
  letter: string;
  /** Badge diameter in CSS pixels. Zero hides the badge. */
  badge: number;
}

/** Props for the map's tile layer. */
interface TileLayerProps {
  /** Ordered tile presentations, including hidden placeholders. */
  tiles: readonly TilePresentation[];
  /** Loaded Rust renderer, when enabled and available. */
  wasm: TerminalWasmModule | undefined;
}

/**
 * Renders the map's tile layer and releases the Wasm instance when it closes.
 * @param props Tile presentations and the optional loaded Wasm module.
 * @return A tile layer hosting the mapped DOM and delegated controls.
 */
export function HeatmapTileLayer({tiles, wasm}: TileLayerProps): ReactElement {
  const host = useRef<HTMLDivElement>(null);
  const layer = useRef<WasmTileLayer | undefined>(undefined);
  const [mounted, setMounted] = useState(false);

  useLayoutEffect(() => {
    if (!host.current || !wasm?.mount_heatmap_tiles) return undefined;
    try {
      layer.current = wasm.mount_heatmap_tiles(host.current, styles);
    } catch {
      return undefined;
    }
    return () => {
      layer.current?.free();
      layer.current = undefined;
    };
  }, [wasm]);

  useLayoutEffect(() => {
    if (!layer.current) {
      setMounted(false);
      return;
    }
    try {
      layer.current.update(tiles);
      setMounted(true);
    } catch {
      layer.current.free();
      layer.current = undefined;
      setMounted(false);
    }
  }, [tiles, wasm]);

  return (
    <>
      <div ref={host} data-heatmap-tiles={mounted ? 'leptos' : undefined} />
      {!mounted && tiles.map(tile => <LegacyTile key={tile.key} tile={tile} />)}
    </>
  );
}

/**
 * Renders one tile for builds using the existing React renderer.
 * @param props The geometry, label and fitted text of one tile.
 * @return An interactive tile or an inert placeholder.
 */
function LegacyTile({tile}: {tile: TilePresentation}): ReactElement {
  const style = {
    left: tile.x,
    top: tile.y,
    width: tile.width,
    height: tile.height,
  };
  if (tile.label === null) {
    return (
      <div className={styles.hiddenTile} style={style} aria-hidden="true" />
    );
  }
  return (
    <div
      role="button"
      tabIndex={tile.tabbable ? 0 : -1}
      data-tile={tile.position}
      className={styles.tile}
      style={{...style, background: tile.fill, color: tile.ink}}
      aria-label={tile.label}
      aria-disabled={tile.chartable ? undefined : true}
    >
      {tile.badge > 0 && (
        <span
          className={styles.badge}
          style={{
            width: tile.badge,
            height: tile.badge,
            fontSize: Math.round(tile.badge * 0.55),
          }}
          aria-hidden="true"
        >
          {tile.letter}
        </span>
      )}
      {tile.title !== null && (
        <span className={styles.tileTitle} style={{fontSize: tile.titleSize}}>
          {tile.title}
        </span>
      )}{' '}
      {tile.value !== null && (
        <span className={styles.tileValue} style={{fontSize: tile.valueSize}}>
          {tile.value}
        </span>
      )}
    </div>
  );
}
