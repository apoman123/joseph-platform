/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tooltips of script drawings on the price pane: Pine label
 * and table cell `tooltip` text shows while the pointer is over the
 * label or cell. Study layers report where they painted tooltips each
 * frame; the chart shows the one under the crosshair as plain text.
 */

'use client';
import type {ChartPort} from '@joseph/chart-core';
import {useEffect, useState, type ReactElement, type RefObject} from 'react';
import type {ScriptHit} from './script-visuals';

/** Tooltip areas per chart, by the layer that painted them. */
const registries = new WeakMap<ChartPort, Map<string, readonly ScriptHit[]>>();

/**
 * Returns the tooltip areas a chart's layers painted last.
 * @param port Chart.
 * @return Areas by layer id.
 */
export function scriptHits(port: ChartPort): Map<string, readonly ScriptHit[]> {
  let registry = registries.get(port);
  if (!registry) {
    registry = new Map();
    registries.set(port, registry);
  }
  return registry;
}

/**
 * Finds the tooltip at a point, the last painted (topmost) first.
 * @param registry Areas by layer.
 * @param x X in pane pixels.
 * @param y Y in pane pixels.
 * @return Tooltip text, or null.
 */
export function hitAt(
  registry: ReadonlyMap<string, readonly ScriptHit[]>,
  x: number,
  y: number
): string | null {
  const layers = [...registry.values()].reverse();
  for (const hits of layers) {
    for (const hit of [...hits].reverse()) {
      const {rect} = hit;
      if (
        x >= rect.x &&
        x <= rect.x + rect.width &&
        y >= rect.y &&
        y <= rect.y + rect.height
      ) {
        return hit.text;
      }
    }
  }
  return null;
}

/**
 * Shows the tooltip of the script drawing under the crosshair.
 * @param props Chart and the element hosting its canvas.
 * @return Tooltip, or nothing.
 */
export function ScriptTooltip({
  port,
  host,
}: {
  port: ChartPort | null;
  host: RefObject<HTMLElement | null>;
}): ReactElement | null {
  const [tip, setTip] = useState<{
    left: number;
    top: number;
    text: string;
  } | null>(null);
  useEffect(() => {
    if (!port) return;
    // Pointer moves, not crosshair moves: tables sit in the empty space
    // right of the last bar, where the crosshair has no time.
    const offMove = port.on('pointerMove', point => {
      const text = hitAt(scriptHits(port), point.x, point.y);
      const element = host.current;
      setTip(
        text && element
          ? {
              left: element.offsetLeft + point.x + 14,
              top: element.offsetTop + point.y + 14,
              text,
            }
          : null
      );
    });
    const offLeave = port.on('crosshairMove', point => {
      if (!point) setTip(null);
    });
    return () => {
      offMove();
      offLeave();
    };
  }, [port, host]);
  if (!tip) return null;
  return (
    <div
      className="script-tooltip"
      role="tooltip"
      data-testid="script-tooltip"
      style={{left: tip.left, top: tip.top}}
    >
      {tip.text}
    </div>
  );
}
