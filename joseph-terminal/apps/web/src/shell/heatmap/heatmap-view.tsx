/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Heatmap tab: stocks, ETFs and crypto coins as a squarified
 * treemap sized and coloured by the chosen metrics.
 *
 * Tiles are absolutely positioned elements laid out in CSS pixels from a
 * ResizeObserver measurement, so text is never stretched. Pointer and key
 * events are delegated to the map; hovering only re-renders the hover
 * outline and card, so 1000 tiles stay smooth. "Download image" redraws the
 * same layout onto a canvas. A click opens a candlestick tab of the tile's
 * instrument; a right click offers the chart, the watchlist and zooming.
 */

'use client';
import type {ChartState} from '@joseph/contracts';
import {encodeShareLink} from '@joseph/terminal-shell';
import {getActiveIntlTag, translate} from '@joseph/i18n';
import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../../composition/runtime';
import {ids} from '../ids';
import {useStore} from '../react-bindings';
import {buildLegend, scheme as schemeOf, segmentOf, textColor} from './colors';
import {heatmapRefreshMs, useHeatmapData} from './data';
import styles from './heatmap.module.css';
import {HeatmapLegend, MISSING_SEGMENT} from './legend';
import {
  chooseGrouping,
  chooseMetric,
  formatMetric,
  groupChanges,
  metricValue,
  peersOf,
  prepareView,
  readSettings,
  type HeatmapSettings,
  type PreparedTile,
} from './model';
import {
  badgeLetter,
  fitTileText,
  scenePng,
  type DrawnTile,
  type ExportScene,
} from './render';
import {HeatmapToolbar} from './toolbar';
import {HeatmapTooltip} from './tooltip';
import {DEFAULT_LAYOUT, layoutHeatmap} from './treemap';
import {HeatmapTileLayer} from './tile-layer';
import type {TilePresentation} from './tile-types';
import {useHeatmapWasm} from './wasm-layout';

/** Command id of the watchlist's "add instrument" command. */
const WATCHLIST_ADD = 'watchlist.add';

/** Legend state before any segment is toggled. */
const NOTHING_HIDDEN: ReadonlySet<number> = new Set();

/** Fixed return scale limits for the overview's seven periods. */
const OVERVIEW_SATURATION: Readonly<Record<string, number>> = {
  change_1d: 3,
  perf_1w: 6,
  perf_1m: 10,
  perf_3m: 20,
  perf_6m: 25,
  perf_ytd: 30,
  perf_1y: 30,
};

/** Hover or keyboard focus on a tile. */
interface Hover {
  /** Index into the prepared tiles. */
  index: number;
  /** Anchor relative to the map. */
  x: number;
  /** Anchor relative to the map. */
  y: number;
}

/**
 * Measures an element's content box with a ResizeObserver.
 * @return Ref callback target and the measured size.
 */
function useSize(): [
  (node: HTMLDivElement | null) => void,
  {w: number; h: number},
] {
  const [size, setSize] = useState({w: 0, h: 0});
  const observer = useRef<ResizeObserver | null>(null);
  const ref = useCallback((node: HTMLDivElement | null) => {
    observer.current?.disconnect();
    observer.current = null;
    if (!node) return;
    const measure = () => {
      const rect = node.getBoundingClientRect();
      const w = node.clientWidth || Math.floor(rect.width);
      const h = Math.floor(rect.height);
      // Compare the stored (floored) size so fractional layout widths
      // cannot trigger a new state object on every measurement.
      setSize(prev => (prev.w === w && prev.h === h ? prev : {w, h}));
    };
    measure();
    if (typeof ResizeObserver !== 'undefined') {
      observer.current = new ResizeObserver(measure);
      observer.current.observe(node);
    }
  }, []);
  return [ref, size];
}

/**
 * Renders a saved heatmap tab.
 * @param props Chart tab, activity, runtime and optional overview dismissal.
 * @return Heatmap with toolbar, legend, map and provenance footer.
 */
export function Heatmap({
  chart,
  active,
  runtime,
  onDismiss,
}: {
  chart: ChartState;
  active: boolean;
  runtime: TerminalRuntime;
  onDismiss?: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  // Re-render the footer clock when the language preference changes.
  useStore(runtime.locale);
  // A boolean, so a new `onDismiss` identity does not rebuild the layout.
  const overview = onDismiss !== undefined;
  const panelKey = overview ? 'heatmap.overview' : `heatmap.${chart.chart_id}`;
  const saved = (workspace.panels as Record<string, unknown> | undefined)?.[
    panelKey
  ];
  const settings = useMemo(() => readSettings(saved), [saved]);
  const save = useCallback(
    (patch: Partial<HeatmapSettings>) =>
      void runtime.dispatch({
        type: 'setPanel',
        featureId: panelKey,
        state: {...settings, ...patch},
      }),
    [runtime, panelKey, settings]
  );
  const data = useHeatmapData(runtime, settings.type, settings.dataset);
  const snapshot = data.snapshot;
  const [mapRef, size] = useSize();
  const wasm = useHeatmapWasm();
  const geometry = wasm?.treemap_layout;
  const section = useRef<HTMLElement>(null);
  const tilesRef = useRef<HTMLDivElement>(null);
  // A stable ref callback: an inline one would detach and re-measure on
  // every render.
  const attachMap = useCallback(
    (node: HTMLDivElement | null) => {
      mapRef(node);
      tilesRef.current = node;
    },
    [mapRef]
  );
  const [hover, setHover] = useState<Hover | null>(null);
  const [menu, setMenu] = useState<Hover | null>(null);
  const [hiddenState, setHiddenState] = useState<{
    key: string;
    hidden: ReadonlySet<number>;
  }>({key: '', hidden: new Set()});
  const [fullscreen, setFullscreen] = useState(false);
  const tooltipId = useId();

  const sizeMetric = snapshot
    ? chooseMetric(snapshot.size_metrics, settings.size, snapshot.default_size)
    : undefined;
  const colorMetric = snapshot
    ? chooseMetric(
        snapshot.color_metrics,
        settings.color,
        snapshot.default_color
      )
    : undefined;
  const grouping = snapshot
    ? chooseGrouping(snapshot, settings.grouping)
    : 'none';
  const legendKey = `${snapshot?.dataset ?? ''}|${colorMetric?.id ?? ''}`;
  const hidden =
    hiddenState.key === legendKey ? hiddenState.hidden : NOTHING_HIDDEN;
  const colors = schemeOf(settings.scheme);

  const view = useMemo(
    () =>
      snapshot && sizeMetric && colorMetric
        ? prepareView(snapshot, {
            size: sizeMetric.id,
            defaultSize: snapshot.default_size,
            color: colorMetric.id,
            grouping,
            zoom: settings.zoom,
          })
        : null,
    [snapshot, sizeMetric, colorMetric, grouping, settings.zoom]
  );
  const legend = useMemo(
    () =>
      buildLegend(
        (view?.tiles ?? [])
          .map(row => row.color)
          .filter((value): value is number => value !== null),
        colorMetric?.scale === 'sequential' ? 'sequential' : 'diverging',
        colors,
        colorMetric?.format === 'percent',
        overview && colorMetric
          ? OVERVIEW_SATURATION[colorMetric.id]
          : undefined
      ),
    [view, colorMetric, colors, overview]
  );
  const layout = useMemo(
    () =>
      view && size.w > 0 && size.h > 0
        ? layoutHeatmap(
            view.groups,
            {x: 0, y: 0, w: size.w, h: size.h},
            overview ? {...DEFAULT_LAYOUT, overflowGroups: true} : undefined,
            geometry
          )
        : {groups: [], tiles: []},
    [view, size.w, size.h, geometry, overview]
  );
  const contentHeight = layout.groups.reduce(
    (height, group) => Math.max(height, group.box.y + group.box.h),
    size.h
  );
  const groupReturns = useMemo(
    () =>
      overview && colorMetric?.format === 'percent'
        ? groupChanges(view?.tiles ?? [], sizeMetric?.id === 'market_cap')
        : new Map<string, number>(),
    [colorMetric, overview, view, sizeMetric]
  );
  const currency = snapshot?.currency ?? '';
  const fillOf = useCallback(
    (row: PreparedTile) => {
      const segment = segmentOf(legend, row.color);
      return segment === null
        ? colors.missing
        : (legend.segments[segment]?.color ?? colors.missing);
    },
    [legend, colors]
  );
  const drawn: DrawnTile[] = useMemo(
    () =>
      layout.tiles.map(placed => {
        const row = view?.tiles[placed.index];
        if (!row) {
          return {
            box: placed.box,
            fill: colors.missing,
            ink: '#ffffff',
            text: fitTileText(placed.box, null, null, false),
            letter: '?',
            hidden: true,
          };
        }
        const segment = segmentOf(legend, row.color);
        const fill = fillOf(row);
        const title =
          settings.title === 'none'
            ? null
            : settings.title === 'description'
              ? (row.tile.name ?? row.tile.symbol)
              : row.tile.symbol;
        const value =
          settings.value === 'color'
            ? formatMetric(colorMetric, row.color, currency)
            : settings.value === 'price'
              ? (row.tile.price ?? '—')
              : settings.value === 'size' && sizeMetric?.id !== 'mono'
                ? formatMetric(
                    sizeMetric,
                    metricValue(row.tile, sizeMetric?.id ?? ''),
                    currency
                  )
                : null;
        return {
          box: placed.box,
          fill,
          ink: textColor(fill),
          text: fitTileText(placed.box, title, value, settings.logo),
          letter: badgeLetter(row.tile.symbol),
          hidden: hidden.has(segment ?? MISSING_SEGMENT),
        };
      }),
    [
      layout,
      view,
      legend,
      fillOf,
      settings.title,
      settings.value,
      settings.logo,
      colorMetric,
      sizeMetric,
      currency,
      hidden,
      colors,
    ]
  );

  const openChart = useCallback(
    (row: PreparedTile | undefined) => {
      const instrumentId = row?.tile.instrument_id;
      if (!instrumentId) return;
      runtime.dispatch({
        type: 'addChart',
        chartId: `chart-${ids.next()}`,
        instrumentId: instrumentId,
        viewType: 'candles',
      });
    },
    [runtime]
  );
  const addToWatchlist = useCallback(
    (row: PreparedTile | undefined) => {
      const instrumentId = row?.tile.instrument_id;
      if (!instrumentId) return;
      runtime.commands
        .execute(WATCHLIST_ADD, {instrumentId})
        .catch(
          () =>
            void runtime.notifier.notify(
              translate('The watchlist is not available.'),
              'error'
            )
        );
    },
    [runtime]
  );

  const tiles = useMemo((): TilePresentation[] => {
    let hasTabStop = false;
    return drawn.map((tile, position) => {
      const row = view?.tiles[layout.tiles[position]?.index ?? -1];
      const active = row && !tile.hidden ? row : undefined;
      // The accessible name starts with the visible text (WCAG 2.5.3).
      const visible = [tile.text.title, tile.text.value]
        .filter(Boolean)
        .join(' ');
      const label = active
        ? [
            visible,
            visible.startsWith(active.tile.symbol) ? null : active.tile.symbol,
            active.tile.name,
            `${colorMetric?.label ?? ''} ${formatMetric(colorMetric, active.color, currency)}`,
            active.tile.instrument_id ? null : translate('no chart available'),
          ]
            .filter(Boolean)
            .join(', ')
        : null;
      const tabbable = label !== null && !hasTabStop;
      hasTabStop ||= tabbable;
      return {
        key: row?.tile.key ?? `empty-${position}`,
        position,
        x: tile.box.x,
        y: tile.box.y,
        width: tile.box.w,
        height: tile.box.h,
        fill: tile.fill,
        ink: tile.ink,
        label,
        chartable: Boolean(active?.tile.instrument_id),
        tabbable,
        title: active ? tile.text.title : null,
        titleSize: tile.text.titleSize,
        value: active ? tile.text.value : null,
        valueSize: tile.text.valueSize,
        letter: tile.letter,
        badge: active ? tile.text.badge : 0,
      };
    });
  }, [drawn, view, layout, colorMetric, currency]);

  /**
   * Finds the prepared tile of a delegated event target.
   * @param target Event target.
   * @return Drawn-tile position and prepared tile, or null.
   */
  const tileAt = (
    target: EventTarget | null
  ): {position: number; row: PreparedTile} | null => {
    const node = (target as HTMLElement | null)?.closest?.('[data-tile]');
    const position = Number(node?.getAttribute('data-tile') ?? NaN);
    const row = view?.tiles[layout.tiles[position]?.index ?? -1];
    return Number.isInteger(position) && row ? {position, row} : null;
  };
  const anchorOf = (position: number): Hover | null => {
    const placed = layout.tiles[position];
    if (!placed) return null;
    return {
      index: placed.index,
      x: placed.box.x + placed.box.w / 2,
      y:
        placed.box.y +
        Math.min(placed.box.h, 24) -
        (tilesRef.current?.scrollTop ?? 0),
    };
  };
  const pointer = (event: ReactMouseEvent) => {
    const rect = tilesRef.current?.getBoundingClientRect();
    return {
      x: event.clientX - (rect?.left ?? 0),
      y: event.clientY - (rect?.top ?? 0),
    };
  };
  const onPointerMove = (event: ReactMouseEvent) => {
    const hit = tileAt(event.target);
    if (!hit) {
      if (hover) setHover(null);
      return;
    }
    const placed = layout.tiles[hit.position];
    setHover({index: placed?.index ?? -1, ...pointer(event)});
  };
  const focusTile = (position: number) => {
    const node = tilesRef.current?.querySelector<HTMLElement>(
      `[data-tile="${position}"]`
    );
    node?.focus();
  };
  const onKeyDown = (event: ReactKeyboardEvent) => {
    const hit = tileAt(event.target);
    if (!hit) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      openChart(hit.row);
    } else if (
      event.key === 'ContextMenu' ||
      (event.key === 'F10' && event.shiftKey)
    ) {
      event.preventDefault();
      setMenu(anchorOf(hit.position));
    } else if (/^Arrow(Right|Down|Left|Up)$/.test(event.key)) {
      event.preventDefault();
      const step = /Right|Down/.test(event.key) ? 1 : -1;
      let next = hit.position + step;
      while (drawn[next]?.hidden) {
        next += step;
      }
      if (next >= 0 && next < drawn.length) focusTile(next);
    } else if (event.key === 'Escape') {
      setMenu(null);
    }
  };
  const menuRow = menu ? view?.tiles[menu.index] : undefined;

  useEffect(() => {
    if (overview && tilesRef.current) tilesRef.current.scrollTop = 0;
  }, [overview, settings.zoom, snapshot?.dataset]);

  useEffect(() => {
    const onChange = () =>
      void setFullscreen(document.fullscreenElement === section.current);
    document.addEventListener('fullscreenchange', onChange);
    return () =>
      void document.removeEventListener('fullscreenchange', onChange);
  }, []);
  useEffect(() => {
    if (!menu) return undefined;
    const close = (event: Event) => {
      if (
        event instanceof KeyboardEvent
          ? event.key === 'Escape'
          : !(event.target as HTMLElement | null)?.closest?.(
              '[data-heatmap-menu]'
            )
      ) {
        setMenu(null);
      }
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [menu]);
  useEffect(() => {
    if (!onDismiss) return undefined;
    const escape = (event: KeyboardEvent) => {
      if (
        event.key !== 'Escape' ||
        event.isComposing ||
        event.defaultPrevented ||
        menu ||
        document.fullscreenElement ||
        document.querySelector('[role="dialog"]') ||
        (event.target instanceof HTMLElement &&
          event.target.closest('input, textarea, select, [contenteditable]'))
      ) {
        return;
      }
      // The overview owns this Escape: the terminal's hotkeys (such as
      // cancelling a drawing) must not also handle it.
      event.preventDefault();
      event.stopPropagation();
      if (settings.zoom !== null) save({zoom: null});
      else onDismiss();
    };
    document.addEventListener('keydown', escape);
    return () => void document.removeEventListener('keydown', escape);
  }, [menu, onDismiss, save, settings.zoom]);

  const scene = (): ExportScene => {
    const font =
      typeof getComputedStyle === 'function' && section.current
        ? getComputedStyle(section.current).fontFamily
        : 'sans-serif';
    return {
      width: size.w,
      height: contentHeight,
      title: [
        snapshot?.demo ? 'DEMO' : null,
        snapshot?.dataset_label,
        settings.zoom,
        sizeMetric?.label,
        colorMetric?.label,
      ]
        .filter(Boolean)
        .join(' · '),
      footer: [
        snapshot
          ? `As of ${new Date(snapshot.generated_at_ms).toISOString()}`
          : null,
        ...(snapshot?.provenance ?? []).map(
          row => `${row.field}: ${row.source}`
        ),
      ]
        .filter(Boolean)
        .join(' · '),
      groups: layout.groups.map(group => ({
        box: group.box,
        header: group.header,
        name: group.name,
      })),
      tiles: drawn,
      font,
      background: '#0a0a0b',
      chrome: '#e8ecee',
    };
  };
  const fileName = () =>
    `heatmap-${snapshot?.dataset ?? 'view'}-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')}.png`;
  const download = async () => {
    try {
      const blob = await scenePng(scene());
      const url = URL.createObjectURL(blob);
      const link = document.createElement('a');
      link.href = url;
      link.download = fileName();
      link.click();
      URL.revokeObjectURL(url);
    } catch (failure) {
      runtime.notifier.notify(
        failure instanceof Error
          ? failure.message
          : translate('Image export failed'),
        'error'
      );
    }
  };
  const copyImage = async () => {
    try {
      if (typeof ClipboardItem === 'undefined' || !navigator.clipboard?.write) {
        throw new Error(
          translate('This browser cannot copy images; download it instead.')
        );
      }
      await navigator.clipboard.write([
        new ClipboardItem({'image/png': scenePng(scene())}),
      ]);
      runtime.notifier.notify(translate('Heatmap image copied.'), 'success');
    } catch (failure) {
      runtime.notifier.notify(
        failure instanceof Error ? failure.message : translate('Copy failed'),
        'error'
      );
    }
  };
  const copyLink = async () => {
    const doc = {...runtime.workspace.get(), active_chart_id: chart.chart_id};
    const url = `${window.location.origin}${window.location.pathname}#ws=${encodeShareLink(doc)}`;
    try {
      await navigator.clipboard.writeText(url);
      runtime.notifier.notify(
        translate('Link copied. It opens this heatmap with the same settings.'),
        'success'
      );
    } catch {
      runtime.notifier.notify(
        translate('Copy failed. Allow clipboard access and try again.'),
        'error'
      );
    }
  };
  const toggleFullscreen = () => {
    if (document.fullscreenElement) {
      void document.exitFullscreen?.().catch(() => undefined);
    } else {
      void section.current?.requestFullscreen?.().catch(() => undefined);
    }
  };

  const hoverRow = hover ? view?.tiles[hover.index] : undefined;
  const hoverBox = hoverRow
    ? layout.tiles.find(row => row.index === hover?.index)?.box
    : undefined;
  const groupWord = t(grouping === 'asset_class' ? 'asset classes' : 'sectors');
  const asOf = snapshot ? new Date(snapshot.generated_at_ms) : null;
  return (
    <section
      ref={section}
      className={styles.heatmap}
      aria-label={t('Heatmap')}
      data-layout-engine={geometry ? 'rust' : 'typescript'}
      onPointerDown={() => {
        if (!active) {
          runtime.dispatch({type: 'setActiveChart', chartId: chart.chart_id});
        }
      }}
    >
      <HeatmapToolbar
        catalog={data.catalog}
        settings={settings}
        dataset={snapshot?.dataset ?? settings.dataset ?? ''}
        datasetLabel={snapshot?.dataset_label ?? t('Loading…')}
        sizes={snapshot?.size_metrics ?? []}
        colors={snapshot?.color_metrics ?? []}
        groupings={snapshot?.groupings ?? []}
        size={sizeMetric?.id ?? ''}
        color={colorMetric?.id ?? ''}
        grouping={grouping}
        onChange={save}
        onRefresh={data.refresh}
        loading={data.loading}
        onDownload={() => void download()}
        onCopyImage={() => void copyImage()}
        onCopyLink={() => void copyLink()}
        fullscreen={fullscreen}
        onFullscreen={toggleFullscreen}
      />
      <div className={styles.subbar}>
        {settings.zoom !== null && view && grouping !== 'none' ? (
          <nav className={styles.breadcrumb} aria-label={t('Heatmap zoom')}>
            <button
              type="button"
              className="j-btn j-btn--sm"
              onClick={() => void save({zoom: null})}
            >
              {t('All {{group}}', {group: groupWord})}
            </button>
            <span aria-hidden="true">›</span>
            <strong aria-current="page">{settings.zoom}</strong>
          </nav>
        ) : (
          <span className={styles.hint}>
            {grouping !== 'none'
              ? t('Click a {{what}} title to zoom in', {
                  what: t(
                    grouping === 'asset_class' ? 'asset class' : 'sector'
                  ),
                })
              : ''}
          </span>
        )}
        {colorMetric && view && (
          <HeatmapLegend
            legend={legend}
            hidden={hidden}
            missing={colors.missing}
            metricLabel={colorMetric.label}
            onToggle={segment => {
              const next = new Set(hidden);
              if (next.has(segment)) next.delete(segment);
              else next.add(segment);
              setHiddenState({key: legendKey, hidden: next});
            }}
          />
        )}
      </div>
      <div className={styles.mapWrap}>
        <div
          ref={attachMap}
          className={styles.map}
          data-scrollable={overview ? 'true' : undefined}
          role="group"
          aria-label={t('{{label}} tiles', {
            label: snapshot?.dataset_label ?? t('Heatmap'),
          })}
          onPointerMove={onPointerMove}
          onPointerLeave={() => void setHover(null)}
          onScroll={() => void setHover(null)}
          onClick={event => void openChart(tileAt(event.target)?.row)}
          onContextMenu={event => {
            const hit = tileAt(event.target);
            if (!hit) return;
            event.preventDefault();
            setMenu({
              index: layout.tiles[hit.position]?.index ?? -1,
              ...pointer(event),
            });
          }}
          onKeyDown={onKeyDown}
          onFocus={event => {
            const hit = tileAt(event.target);
            if (hit) setHover(anchorOf(hit.position));
          }}
          onBlur={() => void setHover(null)}
        >
          {!snapshot ? (
            <p className={styles.status} role={data.error ? 'alert' : 'status'}>
              {data.error ?? t('Loading heatmap…')}
            </p>
          ) : !view?.tiles.length ? (
            <p className={styles.status} role="status">
              {snapshot.tiles.length
                ? t(
                    'No symbol has a value for {{metric}}; choose another Size by.',
                    {metric: sizeMetric?.label ?? t('this size')}
                  )
                : t('No symbols available in this data set.')}
            </p>
          ) : null}
          {layout.groups.map(group => {
            if (!group.header || group.name === null) return null;
            const aggregate = groupReturns.get(group.name);
            const change =
              aggregate === undefined
                ? null
                : formatMetric(colorMetric, aggregate, currency);
            return (
              <button
                key={`h-${group.name}`}
                type="button"
                className={styles.groupHeader}
                aria-label={change ? `${group.name} ${change}` : group.name}
                style={{
                  left: group.header.x,
                  top: group.header.y,
                  width: group.header.w,
                  height: group.header.h,
                }}
                title={
                  settings.zoom === null
                    ? t('Zoom into {{name}}', {name: group.name})
                    : t('Back to all {{group}}', {group: groupWord})
                }
                onClick={event => {
                  event.stopPropagation();
                  save({zoom: settings.zoom === null ? group.name : null});
                }}
              >
                <span>{group.name}</span>
                {change && group.header.w >= 104 && <span>{change}</span>}
              </button>
            );
          })}
          <HeatmapTileLayer tiles={tiles} wasm={wasm} />
          {hoverBox && (
            <div
              className={styles.hoverRing}
              style={{
                left: hoverBox.x,
                top: hoverBox.y,
                width: hoverBox.w,
                height: hoverBox.h,
              }}
              aria-hidden="true"
            />
          )}
        </div>
        {hover && hoverRow && !menu && (
          <HeatmapTooltip
            id={tooltipId}
            target={hoverRow}
            peers={peersOf(view?.tiles ?? [], hoverRow)}
            fillOf={fillOf}
            size={sizeMetric}
            color={colorMetric}
            currency={currency}
            x={hover.x}
            y={hover.y}
            width={size.w}
            height={size.h}
          />
        )}
        {menu && menuRow && (
          <div
            className={`${styles.contextMenu} j-menu`}
            role="menu"
            aria-label={t('{{symbol}} actions', {
              symbol: menuRow.tile.symbol,
            })}
            data-heatmap-menu=""
            style={{
              left: Math.min(menu.x, Math.max(0, size.w - 220)),
              top: Math.min(menu.y, Math.max(0, size.h - 130)),
            }}
          >
            <button
              type="button"
              role="menuitem"
              className="j-menu__item"
              autoFocus
              disabled={!menuRow.tile.instrument_id}
              onClick={() => {
                openChart(menuRow);
                setMenu(null);
              }}
            >
              {t('Open chart')}
            </button>
            <button
              type="button"
              role="menuitem"
              className="j-menu__item"
              disabled={!menuRow.tile.instrument_id}
              onClick={() => {
                addToWatchlist(menuRow);
                setMenu(null);
              }}
            >
              {t('Add to watchlist')}
            </button>
            {menuRow.group !== null && (
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                onClick={() => {
                  save({zoom: settings.zoom === null ? menuRow.group : null});
                  setMenu(null);
                }}
              >
                {settings.zoom === null
                  ? t('Zoom into {{name}}', {name: menuRow.group})
                  : t('Back to all {{group}}', {group: groupWord})}
              </button>
            )}
            {!menuRow.tile.instrument_id && (
              <p className={styles.menuNote}>
                {menuRow.tile.chart_unavailable_reason ??
                  t('No chart on configured venues')}
              </p>
            )}
          </div>
        )}
      </div>
      <footer className={styles.footer}>
        <p>
          {snapshot?.demo && (
            <span className="j-badge j-badge--demo">DEMO</span>
          )}{' '}
          {snapshot && view
            ? t('{{shown}} of {{total}} symbols · {{priced}} priced', {
                shown: view.tiles.length,
                total: snapshot.universe_count,
                priced: snapshot.priced_count,
              })
            : ''}
          {view && view.withoutSize > 0
            ? t(' · {{count}} without {{metric}} not shown', {
                count: view.withoutSize,
                metric: sizeMetric?.label ?? t('a size value'),
              })
            : ''}
          {snapshot ? ` · ${snapshot.currency}` : ''}
          {asOf ? (
            <>
              {` · ${t('as of')} `}
              <time dateTime={asOf.toISOString()}>
                {asOf.toLocaleTimeString(getActiveIntlTag())}
              </time>
            </>
          ) : null}
          {snapshot?.pending
            ? t(' · loading more data…')
            : snapshot &&
              t(' · auto refresh {{seconds}} s', {
                seconds: heatmapRefreshMs(data.error ? null : snapshot) / 1000,
              })}
        </p>
        {data.error && snapshot && (
          <p role="alert">
            {t('Showing the last available snapshot.')} {data.error}
          </p>
        )}
        {(snapshot?.provenance ?? []).map(row => (
          <p key={`${row.field}-${row.source}`}>
            {row.field}: {row.source}
            {row.as_of_ms
              ? ` (${new Date(row.as_of_ms).toISOString().slice(0, 16).replace('T', ' ')} UTC)`
              : ''}
            {row.note ? ` — ${row.note}` : ''}
          </p>
        ))}
        {Object.entries(snapshot?.source_errors ?? {}).map(
          ([source, message]) => (
            <p key={source} role="status" className={styles.sourceError}>
              {source}: {message}
            </p>
          )
        )}
      </footer>
    </section>
  );
}
