/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The "+" beside the price scale: it follows the crosshair's
 * price label, and a click creates an alert at that price (the alerts
 * feature's `alert.create` command). It is a small separate layer over the
 * chart canvas, so the price-scale menus and chart settings stay
 * independent of it; it is hidden in bar replay and when no feature offers
 * `alert.create`.
 */

'use client';
import type {ChartPort} from '@joseph/chart-core';
import type {Timeframe} from '@joseph/contracts';
import {Plus} from 'lucide-react';
import {
  useEffect,
  useRef,
  useState,
  type ReactElement,
  type RefObject,
} from 'react';
import {formatNumber} from './format';
import styles from './price-scale-plus.module.css';
import type {TerminalRuntime} from '../composition/runtime';

/** Size of the button in CSS pixels. */
const SIZE_PX = 18;

/** Props of the "+" button. */
export interface PriceScalePlusProps {
  /** Chart port. */
  port: ChartPort | null;
  /** Canvas host the chart is mounted in. */
  host: RefObject<HTMLElement | null>;
  /** Runtime (commands). */
  runtime: TerminalRuntime;
  /** Chart id. */
  chartId: string;
  /** Chart instrument. */
  instrumentId: string;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Whether the chart is in bar replay (the button is hidden). */
  replay: boolean;
}

/**
 * Renders the "+" at the crosshair's price on the right edge of the plot.
 * @param props Port, host, runtime and chart identity.
 * @return Button, or null while the pointer is off the price pane.
 */
export function PriceScalePlus({
  port,
  host,
  runtime,
  chartId,
  instrumentId,
  timeframe,
  replay,
}: PriceScalePlusProps): ReactElement | null {
  const [at, setAt] = useState<{
    left: number;
    top: number;
    price: number;
  } | null>(null);
  const hovered = useRef(false);
  useEffect(() => {
    if (!port) return;
    let hide: ReturnType<typeof setTimeout> | null = null;
    const off = port.on('crosshairMove', point => {
      const transform = port.transform();
      const element = host.current;
      if (hide) clearTimeout(hide);
      hide = null;
      if (!point || point.price === null || !transform || !element) {
        // Moving onto the button leaves the plot first: give the pointer a
        // moment to arrive before hiding it.
        hide = setTimeout(() => {
          hide = null;
          if (!hovered.current) setAt(null);
        }, 200);
        return;
      }
      setAt({
        left:
          element.offsetLeft +
          (transform.left ?? 0) +
          transform.width -
          SIZE_PX -
          2,
        top: element.offsetTop + point.y - SIZE_PX / 2,
        price: point.price,
      });
    });
    return () => {
      off();
      if (hide) clearTimeout(hide);
    };
  }, [port, host]);
  const offered = runtime.commands.list().some(c => c.id === 'alert.create');
  if (!at || replay || !offered) return null;
  const label = `Add alert at ${formatNumber(at.price, 2)}`;
  return (
    <button
      type="button"
      className={styles.plus}
      data-testid="price-scale-plus"
      aria-label={label}
      title={label}
      style={{left: at.left, top: at.top, width: SIZE_PX, height: SIZE_PX}}
      onPointerEnter={() => void (hovered.current = true)}
      onPointerLeave={() => {
        hovered.current = false;
      }}
      onClick={() => {
        hovered.current = false;
        setAt(null);
        void runtime.commands
          .execute('alert.create', {
            chartId,
            instrumentId,
            timeframe,
            price: at.price,
          })
          .catch(() => undefined);
      }}
    >
      <Plus size={12} aria-hidden="true" />
    </button>
  );
}
