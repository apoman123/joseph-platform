/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Watchlists laid out like TradingView's: a strip of list
 * names, a list menu, sections that fold, rows dragged to reorder or move
 * between sections, a row menu and live prices. Rows are exact-venue
 * instruments; the same symbol on two venues is two rows. Each row carries
 * one flag per symbol (click its left edge, or right-click for the menu),
 * and US stock and ETF rows carry their pre/post-market price. Lists are
 * saved by the market engine per user.
 */

'use client';
import {
  formatAge,
  formatCompactUsd,
  formatFixed,
  formatSignedPct,
  groupThousands,
} from '@joseph/chart-trading';
import type {
  ExtendedHoursQuote,
  Instrument,
  MarketSnapshot,
  WatchlistSection,
} from '@joseph/contracts';
import type {WritableStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Columns3,
  Ellipsis,
  Flag,
  Moon,
  Plus,
  Star,
  Sun,
  X,
} from 'lucide-react';
import {
  useEffect,
  useRef,
  useState,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {usePolling} from '../trading/ui/hooks';
import {useScanJob} from '../trading/ui/scan';
import {
  EmptyState,
  FeedBadge,
  InstrumentLabel,
  Notice,
} from '../trading/ui/primitives';
import type {WatchlistBook} from './book';
import {
  WATCH_COLUMNS,
  absoluteChange,
  formatCompactNumber,
  nextSort,
  sortRows,
  type WatchColumn,
  type WatchSortKey,
  type WatchlistPrefs,
} from './columns';
import {
  addSection,
  clearSections,
  instrumentsOf,
  moveInstrument,
  removeSection,
  renameSection,
  stepInstrument,
  toggleSection,
} from './sections';
import {
  displayOf,
  loadExtendedHours,
  usSymbolOf,
  type ExtendedHoursMap,
} from './extended';
import {FLAG_COLORS, flagOf, symbolOf, withFlag} from './flags';
import styles from './watchlist.module.css';

/** Props of the watchlist panel. */
export interface WatchlistPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** The user's lists (saved by the market engine). */
  book: WatchlistBook;
  /** Columns, sort and row source (persisted by the feature). */
  prefs: WritableStore<WatchlistPrefs>;
  /** Flags by symbol (persisted by the feature). */
  flags: WritableStore<Record<string, number>>;
}

/** Command that reveals a panel tab (the shell's). */
const SHOW_PANEL_COMMAND = 'shell.showPanel';

/** Most snapshots one batch request asks for. */
const SNAPSHOT_BATCH = 50;

/**
 * Refresh interval of the extended-hours quotes: the route spends the
 * provider's API budget, so it refreshes slower than the snapshots.
 */
const EXTENDED_REFRESH_MS = 30_000;

/**
 * Renders one snapshot cell. Prices are grouped decimal strings, never
 * reformatted through a float.
 * @param column Column id.
 * @param snap Snapshot, or null while loading or unavailable.
 * @param failed Whether the snapshot request failed.
 * @return Cell content; `—` for a missing value.
 */
function cellContent(
  column: WatchColumn,
  snap: MarketSnapshot | null,
  failed: boolean
): ReactNode {
  if (column === 'data') {
    if (snap) {
      return (
        <FeedBadge
          state={snap.stale ? 'STALE' : snap.feed_state}
          detail={snap.stale ? formatAge(snap.data_age_ms) : undefined}
        />
      );
    }
    return failed ? (
      <FeedBadge state="UNAVAILABLE" />
    ) : (
      <span className="j-muted">…</span>
    );
  }
  if (!snap) return '—';
  switch (column) {
    case 'last':
      return snap.last ? groupThousands(snap.last) : '—';
    case 'chg': {
      const change = absoluteChange(snap.last, snap.change_24h_pct);
      return change ? groupThousands(change) : '—';
    }
    case 'change':
      return formatSignedPct(snap.change_24h_pct ?? null);
    case 'volume':
      return formatCompactNumber(snap.volume_24h_base);
    case 'mark':
      return snap.mark ? groupThousands(snap.mark) : '—';
    case 'turnover':
      return formatCompactUsd(snap.turnover_24h_quote ?? null);
    case 'spread':
      return snap.spread_pct ? `${formatFixed(snap.spread_pct, 3)}%` : '—';
    case 'funding':
      return formatSignedPct(snap.funding?.normalized_8h_pct ?? null, 4);
    case 'oi':
      return formatCompactUsd(snap.open_interest?.notional_usd ?? null);
    default:
      return '—';
  }
}

/** Snapshot, or the error of its request, per instrument id. */
type SnapshotMap = Record<string, MarketSnapshot | {error: string}>;

/**
 * Renders the row's flag control: the flag glyph at the row's left edge
 * and, when open, the colour menu. Clicking a set flag removes it; an
 * unset one opens the menu, which sets a colour, clears it, or toggles
 * the current colour off.
 * @param props Row instrument, current palette index, open state and the
 *     glyph, pick and close handlers.
 * @return Element.
 */
function FlagControl({
  instrumentId,
  index,
  open,
  onToggle,
  onPick,
  onClose,
}: {
  /** Row's instrument id. */
  instrumentId: string;
  /** Current palette index, or null without a flag. */
  index: number | null;
  /** Whether the colour menu is open. */
  open: boolean;
  /** Glyph click: removes a set flag, opens the menu otherwise. */
  onToggle: () => void;
  /** Menu pick: palette index, or null for no flag. */
  onPick: (color: number | null) => void;
  /** Menu dismiss. */
  onClose: () => void;
}): ReactNode {
  const color = index === null ? null : (FLAG_COLORS[index] ?? null);
  return (
    <span className={styles.menuAnchor}>
      <button
        type="button"
        className={`j-btn j-btn--ghost j-btn--sm j-btn--icon ${styles.flagButton}`}
        aria-label={
          color === null
            ? translate('Flag {{instrument}}', 'features-other', {
                instrument: instrumentId,
              })
            : translate(
                'Remove the {{color}} flag from {{instrument}}',
                'features-other',
                {
                  color: translate(color.label, 'features-other'),
                  instrument: instrumentId,
                }
              )
        }
        title={
          color === null
            ? translate('Choose a flag colour', 'features-other')
            : translate(
                'Click to remove the flag; right-click the row for more',
                'features-other'
              )
        }
        aria-haspopup="menu"
        aria-expanded={open}
        data-testid={`watch-row-flag-${instrumentId}`}
        data-flagged={color !== null}
        onClick={event => {
          // The glyph must not also select the row.
          event.stopPropagation();
          onToggle();
        }}
      >
        <Flag
          size={12}
          aria-hidden
          fill={color === null ? 'none' : 'currentColor'}
          style={color === null ? undefined : {color: color.color}}
        />
      </button>
      {open && (
        <div
          className={`j-menu ${styles.menu} ${styles.flagMenu}`}
          role="menu"
          aria-label={translate(
            'Flag colours for {{instrument}}',
            'features-other',
            {instrument: instrumentId}
          )}
          onClick={event => {
            event.stopPropagation();
            onClose();
          }}
          onKeyDown={event => {
            if (event.key === 'Escape') onClose();
          }}
        >
          {FLAG_COLORS.map((entry, colorIndex) => (
            <button
              key={entry.id}
              type="button"
              role="menuitem"
              className="j-menu__item"
              aria-pressed={index === colorIndex}
              data-testid={`watch-flag-color-${entry.id}`}
              onClick={() => void onPick(colorIndex)}
            >
              <Flag
                size={12}
                aria-hidden
                fill="currentColor"
                style={{color: entry.color}}
              />
              {translate(entry.label, 'features-other')}
            </button>
          ))}
          <button
            type="button"
            role="menuitem"
            className="j-menu__item"
            data-testid="watch-flag-none"
            disabled={index === null}
            onClick={() => void onPick(null)}
          >
            {translate('No flag', 'features-other')}
          </button>
        </div>
      )}
    </span>
  );
}

/**
 * Renders a US row's extended-hours badge: the session state, its price
 * and the change against the session's reference, with the print's
 * timestamp and source in the tooltip.
 * @param props Quote for the row's symbol, or undefined while loading or
 *     unavailable.
 * @return Element, or null without a displayable session.
 */
function ExtendedBadge({
  quote,
}: {
  /** Extended-hours quote, or undefined without one. */
  quote: ExtendedHoursQuote | undefined;
}): ReactNode {
  if (!quote) return null;
  const display = displayOf(quote);
  if (!display) return null;
  const session = quote.market_state;
  const night = session === 'POST' || session === 'CLOSED';
  return (
    <span
      className={styles.extBadge}
      data-testid={`watch-ext-${quote.symbol}`}
      title={`${session} · vs ${display.reference}${
        display.asOfUtc === null ? '' : ` · as of ${display.asOfUtc}`
      } · ${quote.source}`}
    >
      {night ? <Moon size={10} aria-hidden /> : <Sun size={10} aria-hidden />}
      {session}
      <span className="j-tabular">{formatFixed(String(display.price), 2)}</span>
      {display.changePct !== null && (
        <span
          className={`j-tabular ${display.changePct < 0 ? 'j-neg' : 'j-pos'}`}
        >
          {formatSignedPct(String(display.changePct))}
        </span>
      )}
    </span>
  );
}

/**
 * Moves an item one place up or down within a list.
 * @param list List.
 * @param index Index of the item to move.
 * @param delta Direction: -1 moves up, 1 moves down.
 * @return New list, or `list` itself when the item is already at that end.
 */
export function moveItem<T>(
  list: readonly T[],
  index: number,
  delta: -1 | 1
): readonly T[] {
  const target = index + delta;
  if (target < 0 || target >= list.length) return list;
  const next = [...list];
  const [item] = next.splice(index, 1);
  if (item !== undefined) next.splice(target, 0, item);
  return next;
}

/**
 * Fetches snapshots of many instruments: in batches of 50 when the client
 * serves batches, else one by one.
 * @param ctx Feature context.
 * @param ids Instrument ids.
 * @return Snapshot or error per id.
 */
export async function loadSnapshots(
  ctx: WebFeatureContext,
  ids: readonly string[]
): Promise<SnapshotMap> {
  const map: SnapshotMap = {};
  const market = ctx.clients.market;
  if (market.getSnapshots) {
    const batches: string[][] = [];
    for (let at = 0; at < ids.length; at += SNAPSHOT_BATCH) {
      batches.push(ids.slice(at, at + SNAPSHOT_BATCH));
    }
    const lists = await Promise.allSettled(
      batches.map(batch => market.getSnapshots?.(batch))
    );
    lists.forEach((result, i) => {
      if (result.status === 'fulfilled' && result.value) {
        for (const snap of result.value.snapshots) {
          map[snap.instrument_id] = snap;
        }
        for (const failure of result.value.failures) {
          map[failure.instrument_id] = {error: failure.message};
        }
        return;
      }
      for (const id of batches[i] ?? []) {
        map[id] = {error: 'Unavailable'};
      }
    });
    return map;
  }
  const settled = await Promise.allSettled(
    ids.map(id => market.getSnapshot(id))
  );
  settled.forEach((result, i) => {
    const id = ids[i];
    if (!id) return;
    map[id] =
      result.status === 'fulfilled' ? result.value : {error: 'Unavailable'};
  });
  return map;
}

/** Re-scan interval of the qualified list. */
const QUALIFIED_REFRESH_MS = 300_000;

/** Qualified perpetuals and the state of their scan. */
interface QualifiedList {
  /** Matching instrument ids, most active first. */
  ids: string[];
  /** Message of a failed scan, or null. */
  error: string | null;
  /** Whether the first scan is still running. */
  loading: boolean;
}

/**
 * Scans the perpetuals with the built-in Liquidity qualification filter
 * while enabled, again five minutes after each scan finished.
 * @param ctx Feature context.
 * @param enabled Whether the qualified list is shown.
 * @return Matching ids and scan state.
 */
function useQualified(ctx: WebFeatureContext, enabled: boolean): QualifiedList {
  const scan = useScanJob(ctx.clients.scripts);
  const {start, running, job} = scan;
  useEffect(() => {
    if (!enabled || running) return;
    const run = () =>
      void start({
        market_type: 'perp',
        order_by: 'turnover',
        max_symbols: 200,
        conditions: [{script_id: 'builtin:liquidity-qualification'}],
      });
    if (!job) {
      run();
      return;
    }
    const timer = setTimeout(run, QUALIFIED_REFRESH_MS);
    return () => void clearTimeout(timer);
  }, [enabled, running, job, start]);
  return {
    ids: (job?.matches ?? []).map(match => String(match.instrument_id)),
    error: scan.error ?? job?.error ?? null,
    loading: !job || (running && !(job.matches ?? []).length),
  };
}

/** A name being typed: a new list, a rename or a section title. */
interface NameEdit {
  /** What the name is for. */
  kind: 'new' | 'rename' | 'section' | 'section-title';
  /** Section being renamed (`section-title` only). */
  sectionId?: string;
  /** Initial text. */
  initial: string;
}

/** Labels of the name editor by kind. */
const NAME_LABELS: Readonly<Record<NameEdit['kind'], string>> = {
  'new': 'New list name',
  'rename': 'List name',
  'section': 'Section title',
  'section-title': 'Section title',
};

/**
 * Renders a one-line name editor; Enter saves and Escape cancels.
 * @param props Edit, save and cancel handlers.
 * @return Form element.
 */
function NameEditor({
  edit,
  onSave,
  onCancel,
}: {
  edit: NameEdit;
  onSave: (name: string) => void;
  onCancel: () => void;
}): ReactNode {
  const [text, setText] = useState(edit.initial);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (text.trim()) onSave(text.trim());
  };
  return (
    <form className={styles.nameForm} onSubmit={submit}>
      <input
        className="j-input"
        aria-label={translate(NAME_LABELS[edit.kind], 'features-other')}
        data-testid="watchlist-name-input"
        value={text}
        maxLength={64}
        autoFocus
        onChange={event => void setText(event.target.value)}
        onKeyDown={event => {
          if (event.key === 'Escape') onCancel();
        }}
      />
      <button
        type="submit"
        className="j-btn j-btn--sm"
        data-testid="watchlist-name-save"
      >
        {translate('Save', 'features-other')}
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--sm"
        onClick={onCancel}
      >
        {translate('Cancel', 'features-other')}
      </button>
    </form>
  );
}

/**
 * Renders the watchlist panel: the open list (or the perpetuals that pass
 * the built-in Liquidity qualification filter) with prices polled every
 * 5 s.
 * @param props Feature context, the user's lists and the preferences.
 * @return Panel element.
 */
export function WatchlistPanel({
  ctx,
  book,
  prefs,
  flags,
}: WatchlistPanelProps): ReactNode {
  const state = useStore(book.state);
  const view = useStore(prefs);
  const flagMap = useStore(flags);
  const qualifiedSource = view.source === 'qualified';
  const qualified = useQualified(ctx, qualifiedSource);
  const active =
    state.lists.find(list => list.watchlist_id === state.activeId) ?? null;
  const sections: readonly WatchlistSection[] = active?.sections ?? [];
  const mine = active ? instrumentsOf(active) : [];
  const list = qualifiedSource ? qualified.ids : mine;
  const [showColumns, setShowColumns] = useState(false);
  const [listMenu, setListMenu] = useState(false);
  const [rowMenu, setRowMenu] = useState<string | null>(null);
  const [flagMenu, setFlagMenu] = useState<string | null>(null);
  const [editing, setEditing] = useState<NameEdit | null>(null);
  const [dragged, setDragged] = useState<string | null>(null);
  const selection = useStore(ctx.selection);
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Instrument[]>([]);
  const rows = useRef(new Map<string, HTMLTableRowElement | null>());
  const snapshots = usePolling<SnapshotMap>(
    () => loadSnapshots(ctx, list),
    list.join('|'),
    5000
  );
  // The US tickers of the rows, for the extended-hours indicator.
  const usSymbols: string[] = [];
  for (const id of list) {
    const symbol = usSymbolOf(id);
    if (symbol !== null && !usSymbols.includes(symbol)) {
      usSymbols.push(symbol);
    }
  }
  const extended = usePolling<ExtendedHoursMap>(
    () => loadExtendedHours(ctx, usSymbols),
    usSymbols.join('|'),
    EXTENDED_REFRESH_MS
  );

  // Search from two characters on, once typing pauses for 200 ms.
  useEffect(() => {
    const q = query.trim();
    if (q.length < 2) {
      setResults([]);
      return;
    }
    let alive = true;
    const timer = setTimeout(() => {
      ctx.clients.market.listInstruments({q, prefer: mine}).then(
        response => alive && void setResults(response.instruments.slice(0, 12)),
        () => alive && void setResults([])
      );
    }, 200);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
    // `mine` only ranks the results; searching again for it is not needed.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- see above.
  }, [ctx.clients.market, query]);

  const add = (instrumentId: string) => {
    void book.add(instrumentId);
    setQuery('');
    setResults([]);
  };
  const remove = (instrumentId: string) => {
    if (!qualifiedSource) void book.removeItem(instrumentId);
  };
  // One flag per symbol, shown in every list; null clears it.
  const setFlag = (instrumentId: string, color: number | null) => {
    void flags.update(current =>
      withFlag(current, symbolOf(instrumentId), color)
    );
    setFlagMenu(null);
  };
  // The star in the panel's search: add or remove the result from the
  // open list, like the symbol search's star.
  const star = (instrumentId: string) => {
    const name = active?.name ?? '';
    void book.toggle(instrumentId).then(outcome => {
      if (outcome === 'added') {
        ctx.notifier.notify(
          translate('{{instrument}} added to {{list}}.', 'features-other', {
            instrument: instrumentId,
            list: name,
          }),
          'success'
        );
      } else if (outcome === 'removed') {
        ctx.notifier.notify(
          translate('{{instrument}} removed from {{list}}.', 'features-other', {
            instrument: instrumentId,
            list: name,
          })
        );
      }
    });
  };
  // Reordering works only in the manual order of the user's list.
  const manual = view.sort === null && !qualifiedSource;
  const step = (instrumentId: string, delta: -1 | 1) => {
    if (!manual) return;
    void book.edit(current => stepInstrument(current, instrumentId, delta));
    // Keep keyboard focus on the moved row once React has re-rendered.
    requestAnimationFrame(() => rows.current.get(instrumentId)?.focus());
  };
  const snapshotById: Record<string, MarketSnapshot | null> = {};
  for (const id of list) {
    const snap = snapshots.data?.[id];
    snapshotById[id] = snap && !('error' in snap) ? snap : null;
  }
  const columns = WATCH_COLUMNS.filter(c => view.columns.includes(c.id));
  const sortBy = (key: WatchSortKey) =>
    void prefs.update(p => ({...p, sort: nextSort(p.sort, key)}));
  const ariaSort = (key: WatchSortKey) =>
    view.sort?.key === key
      ? view.sort.dir === 'asc'
        ? 'ascending'
        : 'descending'
      : undefined;
  // Display order: every section's rows (sorted within the section), or
  // the qualified list.
  const groups: Array<{section: WatchlistSection | null; ids: string[]}> =
    qualifiedSource
      ? [{section: null, ids: sortRows(list, view.sort, snapshotById)}]
      : sections.map(section => ({
          section,
          ids: sortRows(section.instrument_ids, view.sort, snapshotById),
        }));
  const visible = groups.flatMap(group =>
    group.section?.collapsed ? [] : group.ids
  );
  const onRowKey = (event: KeyboardEvent<HTMLTableRowElement>, id: string) => {
    const at = visible.indexOf(id);
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const delta = event.key === 'ArrowDown' ? 1 : -1;
      if (event.altKey) step(id, delta);
      else rows.current.get(visible[at + delta] ?? '')?.focus();
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      ctx.select({instrumentId: id});
    } else if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault();
      remove(id);
    }
  };
  /**
   * Moves the dragged row next to a row or to the end of a section.
   * @param event Drop event.
   * @param section Target section.
   * @param targetId Row dropped on, or null for the section heading.
   */
  const drop = (
    event: DragEvent,
    section: WatchlistSection,
    targetId: string | null
  ) => {
    event.preventDefault();
    const moving = dragged ?? event.dataTransfer.getData('text/plain');
    setDragged(null);
    if (!manual || !moving || moving === targetId) return;
    void book.edit(current => {
      const target = current.find(s => s.section_id === section.section_id);
      if (!target) return [...current];
      const rest = target.instrument_ids.filter(id => id !== moving);
      let index = rest.length;
      if (targetId !== null) {
        index = rest.indexOf(targetId);
        const from = target.instrument_ids.indexOf(moving);
        // Dragged down within its section, it lands after the target.
        if (from >= 0 && from < target.instrument_ids.indexOf(targetId)) {
          index += 1;
        }
      }
      return moveInstrument(current, moving, section.section_id, index);
    });
  };
  const allowDrop = (event: DragEvent) => {
    if (manual) event.preventDefault();
  };
  const saveName = (name: string) => {
    const edit = editing;
    setEditing(null);
    if (!edit) return;
    if (edit.kind === 'new') void book.create(name);
    else if (edit.kind === 'rename') void book.rename(name);
    else if (edit.kind === 'section') {
      void book.edit(current => addSection(current, name));
    } else if (edit.sectionId) {
      const sectionId = edit.sectionId;
      void book.edit(current => renameSection(current, sectionId, name));
    }
  };
  const menuAction = (action: () => void) => {
    setListMenu(false);
    action();
  };
  const addAlert = (instrumentId: string) => {
    ctx.select({instrumentId});
    void ctx.commands
      .execute(SHOW_PANEL_COMMAND, {slot: 'bottom-panel', id: 'alerts.manager'})
      .catch(() => undefined);
  };

  /**
   * Renders one row of the table.
   * @param id Instrument id.
   * @param section Section of the row (null in the qualified list).
   * @return Table row.
   */
  const renderRow = (id: string, section: WatchlistSection | null) => {
    const snap = snapshots.data?.[id];
    const ok = snap && !('error' in snap) ? snap : null;
    const change = ok?.change_24h_pct ?? null;
    const others = sections.filter(
      other => other.section_id !== section?.section_id
    );
    const flagIndex = flagOf(flagMap, symbolOf(id));
    const usSymbol = usSymbolOf(id);
    const extendedEntry =
      usSymbol === null ? undefined : extended.data?.[usSymbol];
    const extendedQuote =
      extendedEntry && !('error' in extendedEntry) ? extendedEntry : undefined;
    return (
      <tr
        key={id}
        ref={el => {
          rows.current.set(id, el);
        }}
        tabIndex={0}
        aria-selected={selection.instrumentId === id}
        className={`${styles.row} ${dragged === id ? styles.dragging : ''}`}
        draggable={manual}
        onDragStart={event => {
          event.dataTransfer.setData('text/plain', id);
          event.dataTransfer.effectAllowed = 'move';
          setDragged(id);
        }}
        onDragEnd={() => void setDragged(null)}
        onDragOver={allowDrop}
        onDrop={event => {
          if (section) drop(event, section, id);
        }}
        onClick={() => void ctx.select({instrumentId: id})}
        onContextMenu={event => {
          // Right-click opens the row menu, whose Flag item opens the
          // colour menu.
          event.preventDefault();
          setRowMenu(id);
        }}
        onKeyDown={e => void onRowKey(e, id)}
        data-testid={`watch-row-${id}`}
      >
        <td>
          <span className={styles.instrumentCell}>
            <FlagControl
              instrumentId={id}
              index={flagIndex}
              open={flagMenu === id}
              onToggle={() => {
                if (flagIndex !== null) setFlag(id, null);
                else setFlagMenu(open => (open === id ? null : id));
              }}
              onPick={color => void setFlag(id, color)}
              onClose={() => void setFlagMenu(null)}
            />
            <InstrumentLabel instrumentId={id} />
            <ExtendedBadge quote={extendedQuote} />
          </span>
        </td>
        {columns.map(column => (
          <td
            key={column.id}
            className={
              column.id === 'data'
                ? undefined
                : (column.id === 'change' || column.id === 'chg') && change
                  ? `j-num ${change.startsWith('-') ? 'j-neg' : 'j-pos'}`
                  : 'j-num'
            }
          >
            {cellContent(column.id, ok, Boolean(snap) && !ok)}
          </td>
        ))}
        <td className={styles.actions}>
          {qualifiedSource ? (
            <button
              type="button"
              className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
              aria-label={translate(
                'Add {{instrument}} to my list',
                'features-other',
                {instrument: id}
              )}
              disabled={mine.includes(id) || !active}
              onClick={e => {
                // Row buttons must not also select the row.
                e.stopPropagation();
                add(id);
              }}
            >
              <Plus size={14} aria-hidden />
            </button>
          ) : (
            <>
              <button
                type="button"
                className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
                aria-label={translate(
                  'Move {{instrument}} up',
                  'features-other',
                  {instrument: id}
                )}
                disabled={visible[0] === id || !manual}
                onClick={e => {
                  e.stopPropagation();
                  step(id, -1);
                }}
              >
                <ArrowUp size={14} aria-hidden />
              </button>
              <button
                type="button"
                className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
                aria-label={translate(
                  'Move {{instrument}} down',
                  'features-other',
                  {instrument: id}
                )}
                disabled={visible[visible.length - 1] === id || !manual}
                onClick={e => {
                  e.stopPropagation();
                  step(id, 1);
                }}
              >
                <ArrowDown size={14} aria-hidden />
              </button>
              <span className={styles.menuAnchor}>
                <button
                  type="button"
                  className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
                  aria-label={translate(
                    'More actions for {{instrument}}',
                    'features-other',
                    {instrument: id}
                  )}
                  aria-haspopup="menu"
                  aria-expanded={rowMenu === id}
                  data-testid={`watch-row-menu-${id}`}
                  onClick={e => {
                    e.stopPropagation();
                    setRowMenu(open => (open === id ? null : id));
                  }}
                >
                  <Ellipsis size={14} aria-hidden />
                </button>
                {rowMenu === id && (
                  <div
                    className={`j-menu ${styles.menu}`}
                    role="menu"
                    aria-label={translate(
                      'Actions for {{instrument}}',
                      'features-other',
                      {instrument: id}
                    )}
                    onClick={e => {
                      e.stopPropagation();
                      setRowMenu(null);
                    }}
                    onKeyDown={e => {
                      if (e.key === 'Escape') setRowMenu(null);
                    }}
                  >
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      onClick={() => void ctx.select({instrumentId: id})}
                    >
                      {translate('Open chart', 'features-other')}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      onClick={() => void addAlert(id)}
                    >
                      {translate('Add alert', 'features-other')}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      data-testid={`watch-row-flag-item-${id}`}
                      onClick={() => {
                        setRowMenu(null);
                        setFlagMenu(id);
                      }}
                    >
                      {flagIndex === null
                        ? translate('Flag…', 'features-other')
                        : translate('Change flag…', 'features-other')}
                    </button>
                    {others.map(other => (
                      <button
                        key={other.section_id}
                        type="button"
                        role="menuitem"
                        className="j-menu__item"
                        disabled={!manual}
                        onClick={() =>
                          void book.edit(current =>
                            moveInstrument(
                              current,
                              id,
                              other.section_id,
                              Number.MAX_SAFE_INTEGER
                            )
                          )
                        }
                      >
                        {translate('Move to {{title}}', 'features-other', {
                          title:
                            other.title || translate('top', 'features-other'),
                        })}
                      </button>
                    ))}
                    <button
                      type="button"
                      role="menuitem"
                      className="j-menu__item"
                      onClick={() => void remove(id)}
                    >
                      {translate('Remove', 'features-other')}
                    </button>
                  </div>
                )}
              </span>
              <button
                type="button"
                className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
                aria-label={translate(
                  'Remove {{instrument}} from watchlist',
                  'features-other',
                  {instrument: id}
                )}
                onClick={e => {
                  e.stopPropagation();
                  remove(id);
                }}
              >
                <X size={14} aria-hidden />
              </button>
            </>
          )}
        </td>
      </tr>
    );
  };

  return (
    <section
      className="j-panel"
      aria-label={translate('Watchlist', 'features-other')}
    >
      <header className="j-panel__header">
        <h2>{translate('Watchlist', 'features-other')}</h2>
        <span className={styles.grow} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">
            {translate('Demo', 'features-other')}
          </span>
        )}
        <span className={styles.menuAnchor}>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--sm"
            aria-haspopup="menu"
            aria-expanded={listMenu}
            data-testid="watchlist-menu"
            onClick={() => void setListMenu(open => !open)}
          >
            {active?.name ?? translate('Lists', 'features-other')}
            <ChevronDown size={12} aria-hidden="true" />
          </button>
          {listMenu && (
            <div
              className={`j-menu ${styles.menu}`}
              role="menu"
              aria-label={translate('Watchlist menu', 'features-other')}
            >
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                data-testid="watchlist-new"
                onClick={() =>
                  void menuAction(
                    () => void setEditing({kind: 'new', initial: ''})
                  )
                }
              >
                {translate('New list…', 'features-other')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                disabled={!active}
                onClick={() =>
                  void menuAction(
                    () =>
                      void setEditing({
                        kind: 'rename',
                        initial: active?.name ?? '',
                      })
                  )
                }
              >
                {translate('Rename list…', 'features-other')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                data-testid="watchlist-add-section"
                disabled={!active}
                onClick={() =>
                  void menuAction(
                    () => void setEditing({kind: 'section', initial: ''})
                  )
                }
              >
                {translate('Add section…', 'features-other')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                disabled={!active}
                onClick={() =>
                  void menuAction(() => void book.edit(clearSections))
                }
              >
                {translate('Clear list', 'features-other')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="j-menu__item"
                data-testid="watchlist-delete"
                disabled={!active}
                onClick={() => void menuAction(() => void book.remove())}
              >
                {translate('Delete list', 'features-other')}
              </button>
            </div>
          )}
        </span>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
          aria-label={translate('Choose columns', 'features-other')}
          aria-expanded={showColumns}
          data-testid="watch-columns"
          onClick={() => void setShowColumns(open => !open)}
        >
          <Columns3 size={14} aria-hidden="true" />
        </button>
      </header>
      <div className={`j-panel__body ${styles.body}`}>
        {state.lists.length > 0 && (
          <div
            className={styles.strip}
            role="tablist"
            aria-label={translate('Watchlists', 'features-other')}
          >
            {state.lists.map(item => (
              <button
                key={item.watchlist_id}
                type="button"
                role="tab"
                aria-selected={item.watchlist_id === state.activeId}
                className={styles.tab}
                data-testid={`watchlist-tab-${item.name}`}
                onClick={() => void book.select(item.watchlist_id)}
                onDoubleClick={() => {
                  book.select(item.watchlist_id);
                  setEditing({kind: 'rename', initial: item.name});
                }}
              >
                {item.name}
              </button>
            ))}
          </div>
        )}
        {editing && (
          <NameEditor
            key={`${editing.kind}-${editing.sectionId ?? ''}`}
            edit={editing}
            onSave={saveName}
            onCancel={() => void setEditing(null)}
          />
        )}
        {state.error && (
          <Notice tone="warning">
            {translate('Watchlists: {{error}}', 'features-other', {
              error: state.error,
            })}
          </Notice>
        )}
        <div
          className="j-segmented"
          role="group"
          aria-label={translate('Watchlist source', 'features-other')}
        >
          <button
            type="button"
            aria-pressed={!qualifiedSource}
            onClick={() => void prefs.update(p => ({...p, source: 'mine'}))}
          >
            {translate('My list', 'features-other')}
          </button>
          <button
            type="button"
            aria-pressed={qualifiedSource}
            data-testid="watch-source-qualified"
            onClick={() =>
              void prefs.update(p => ({...p, source: 'qualified'}))
            }
          >
            {translate('Qualified perpetuals', 'features-other')}
          </button>
        </div>
        {showColumns && (
          <fieldset
            className={styles.columns}
            aria-label={translate('Columns', 'features-other')}
          >
            <legend className="j-label">
              {translate('Columns', 'features-other')}
            </legend>
            {WATCH_COLUMNS.map(column => (
              <label
                key={column.id}
                className="j-check"
                title={translate(column.title, 'features-other')}
              >
                <input
                  type="checkbox"
                  checked={view.columns.includes(column.id)}
                  data-testid={`watch-column-${column.id}`}
                  onChange={event =>
                    void prefs.update(p => {
                      const next = event.target.checked
                        ? [...p.columns, column.id]
                        : p.columns.filter(c => c !== column.id);
                      // The last visible column cannot be turned off.
                      return next.length > 0 ? {...p, columns: next} : p;
                    })
                  }
                />
                {translate(column.label, 'features-other')}
              </label>
            ))}
          </fieldset>
        )}
        {qualifiedSource && (
          <p className={styles.hint}>
            {translate(
              'Exact-venue perpetuals that pass the built-in Liquidity qualification filter, scanned on the market engine every five minutes. Missing data is never counted as qualified.',
              'features-other'
            )}
          </p>
        )}
        {qualified.error && qualifiedSource && (
          <Notice tone="danger">
            {translate(
              'Qualified list unavailable: {{error}}',
              'features-other',
              {error: qualified.error}
            )}
          </Notice>
        )}
        <div className={styles.search} hidden={qualifiedSource || !active}>
          <label className="j-label" htmlFor="watchlist-search">
            {translate('Add instrument', 'features-other')}
          </label>
          <input
            id="watchlist-search"
            className="j-input"
            placeholder={translate('Search BTC, ETH, SOL', 'features-other')}
            value={query}
            autoComplete="off"
            onChange={e => void setQuery(e.target.value)}
            onKeyDown={e => {
              const first = results[0];
              if (e.key === 'Enter' && first) {
                // Like the symbol search: Enter adds, Shift+Enter stars.
                if (e.shiftKey) star(first.instrument_id);
                else add(first.instrument_id);
              }
              if (e.key === 'Escape') setQuery('');
            }}
          />
          {results.length > 0 && (
            <ul
              className={styles.results}
              role="listbox"
              aria-label={translate('Search results', 'features-other')}
            >
              {results.map(instrument => {
                const held = mine.includes(instrument.instrument_id);
                return (
                  <li
                    key={instrument.instrument_id}
                    role="option"
                    aria-selected={false}
                  >
                    <button
                      type="button"
                      className="j-menu__item"
                      onClick={() => void add(instrument.instrument_id)}
                    >
                      <InstrumentLabel
                        instrumentId={instrument.instrument_id}
                        showType
                      />
                      {held && (
                        <span className="j-muted">
                          {translate('Added', 'features-other')}
                        </span>
                      )}
                      {/* An option holds no control of its own (a listbox
                          row is one target): the star is for the pointer,
                          Shift+Enter for the keyboard, like the symbol
                          search's star. */}
                      <span
                        className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
                        aria-hidden="true"
                        data-starred={held}
                        title={
                          held
                            ? translate(
                                'Remove {{instrument}} from the watchlist',
                                'features-other',
                                {instrument: instrument.instrument_id}
                              )
                            : translate(
                                'Add {{instrument}} to the watchlist',
                                'features-other',
                                {instrument: instrument.instrument_id}
                              )
                        }
                        data-testid={`watch-star-${instrument.instrument_id}`}
                        onClick={event => {
                          // Starring must not also add the row.
                          event.stopPropagation();
                          star(instrument.instrument_id);
                        }}
                      >
                        <Star
                          size={12}
                          aria-hidden="true"
                          fill={held ? 'currentColor' : 'none'}
                        />
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
        {snapshots.error && (
          <Notice tone="warning">
            {translate(
              'Prices could not be refreshed: {{error}}',
              'features-other',
              {error: snapshots.error}
            )}
          </Notice>
        )}
        {!qualifiedSource && !active ? (
          <EmptyState
            title={
              state.loaded
                ? translate('No watchlist', 'features-other')
                : translate('Loading watchlists…', 'features-other')
            }
          >
            {state.loaded && (
              <button
                type="button"
                className="j-btn j-btn--sm"
                onClick={() => void setEditing({kind: 'new', initial: ''})}
              >
                {translate('New list', 'features-other')}
              </button>
            )}
          </EmptyState>
        ) : list.length === 0 && (qualifiedSource || sections.length < 2) ? (
          qualifiedSource ? (
            <EmptyState
              title={translate('No qualified perpetuals', 'features-other')}
            >
              {qualified.loading
                ? translate('Scanning the perpetuals…', 'features-other')
                : translate(
                    'No perpetual passes the Liquidity qualification filter right now.',
                    'features-other'
                  )}
            </EmptyState>
          ) : (
            <EmptyState
              title={translate('Your watchlist is empty', 'features-other')}
            >
              {translate(
                "Search above or star a result in the symbol search to add an instrument from any venue. Each venue's contract is listed separately.",
                'features-other'
              )}
            </EmptyState>
          )
        ) : (
          <table
            className="j-table"
            aria-label={translate('Watched instruments', 'features-other')}
          >
            <thead>
              <tr>
                <th aria-sort={ariaSort('symbol')}>
                  <button
                    type="button"
                    className={styles.sortable}
                    onClick={() => void sortBy('symbol')}
                  >
                    {translate('Instrument', 'features-other')}
                  </button>
                </th>
                {columns.map(column => (
                  <th
                    key={column.id}
                    className={column.id === 'data' ? undefined : 'j-num'}
                    title={translate(column.title, 'features-other')}
                    aria-sort={ariaSort(column.id)}
                  >
                    <button
                      type="button"
                      className={styles.sortable}
                      data-testid={`watch-sort-${column.id}`}
                      onClick={() => void sortBy(column.id)}
                    >
                      {translate(column.label, 'features-other')}
                      {view.sort?.key === column.id
                        ? view.sort.dir === 'asc'
                          ? ' ▲'
                          : ' ▼'
                        : ''}
                    </button>
                  </th>
                ))}
                <th>
                  <span className={styles.srOnly}>
                    {translate('Actions', 'features-other')}
                  </span>
                </th>
              </tr>
            </thead>
            {groups.map(group => (
              <tbody
                key={group.section?.section_id ?? 'qualified'}
                data-testid={
                  group.section
                    ? `watch-section-${group.section.section_id}`
                    : undefined
                }
              >
                {group.section &&
                  (group.section.title || sections.length > 1) && (
                    <SectionHeading
                      section={group.section}
                      span={columns.length + 2}
                      canRemove={sections.length > 1}
                      onToggle={() => {
                        const sectionId = group.section?.section_id ?? '';
                        void book.edit(current =>
                          toggleSection(current, sectionId)
                        );
                      }}
                      onRename={() =>
                        void setEditing({
                          kind: 'section-title',
                          sectionId: group.section?.section_id,
                          initial: group.section?.title ?? '',
                        })
                      }
                      onRemove={() => {
                        const sectionId = group.section?.section_id ?? '';
                        void book.edit(current =>
                          removeSection(current, sectionId)
                        );
                      }}
                      onDragOver={allowDrop}
                      onDrop={event => {
                        if (group.section) drop(event, group.section, null);
                      }}
                    />
                  )}
                {!group.section?.collapsed &&
                  group.ids.map(id => renderRow(id, group.section))}
              </tbody>
            ))}
          </table>
        )}
        <p className={styles.hint}>
          {manual
            ? translate(
                'Arrow keys move between rows, Enter opens the chart, Alt+arrows reorder, Delete removes; drag rows to reorder or move them to a section. Click a column to sort; click it again to return to your order.',
                'features-other'
              )
            : translate(
                'Arrow keys move between rows, Enter opens the chart. Click a column to sort; click it again to return to your order.',
                'features-other'
              )}
        </p>
      </div>
    </section>
  );
}

/**
 * Renders a section heading row: fold toggle, title, rename and remove;
 * dropping a row on it moves the row to the end of the section.
 * @param props Section, column span and handlers.
 * @return Table row.
 */
function SectionHeading({
  section,
  span,
  canRemove,
  onToggle,
  onRename,
  onRemove,
  onDragOver,
  onDrop,
}: {
  section: WatchlistSection;
  span: number;
  canRemove: boolean;
  onToggle: () => void;
  onRename: () => void;
  onRemove: () => void;
  onDragOver: (event: DragEvent) => void;
  onDrop: (event: DragEvent) => void;
}): ReactNode {
  const title = section.title || translate('Top', 'features-other');
  return (
    <tr
      className={styles.sectionRow}
      onDragOver={onDragOver}
      onDrop={onDrop}
      data-testid={`watch-heading-${section.title || 'top'}`}
    >
      <td colSpan={span}>
        <button
          type="button"
          className={styles.sectionToggle}
          aria-expanded={!section.collapsed}
          onClick={onToggle}
          onDoubleClick={onRename}
        >
          {section.collapsed ? (
            <ChevronRight size={12} aria-hidden="true" />
          ) : (
            <ChevronDown size={12} aria-hidden="true" />
          )}
          {title}
          <span className="j-muted"> {section.instrument_ids.length}</span>
        </button>
        <span className={styles.sectionActions}>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--sm"
            aria-label={translate(
              'Rename section {{title}}',
              'features-other',
              {title}
            )}
            onClick={onRename}
          >
            {translate('Rename', 'features-other')}
          </button>
          {canRemove && (
            <button
              type="button"
              className="j-btn j-btn--ghost j-btn--sm j-btn--icon"
              aria-label={translate(
                'Remove section {{title}}',
                'features-other',
                {title}
              )}
              onClick={onRemove}
            >
              <X size={12} aria-hidden="true" />
            </button>
          )}
        </span>
      </td>
    </tr>
  );
}
