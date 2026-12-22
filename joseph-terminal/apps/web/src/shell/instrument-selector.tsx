/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Symbol search: asset-class groups (Crypto, Taiwan stocks,
 * US stocks, Bonds & rates), venue filter and search by symbol, coin name
 * or company name over exact venue instruments, ranked by the market
 * engine (docs/WATCHLISTS_AND_SEARCH.md).
 *
 * Results always show the canonical venue-scoped id, so `BTCUSDT` on
 * Binance is never confused with `BTC` on Hyperliquid. Rows show the
 * matched text highlighted, the last price and today's change (one batch
 * request for the rows on screen), venue badges, and a star that adds the
 * instrument to the open watchlist. Arrow keys move through the rows,
 * Enter opens one and Shift+Enter stars it. An empty box lists the recent
 * picks, and the caller's own symbols (recents and the open watchlist)
 * rank first. The `symbol.search.open` command opens the search with
 * initial text (typing a letter on the chart runs it).
 */

'use client';
import {formatSignedPct, groupThousands} from '@joseph/chart-trading';
import {
  VENUE_NAMES,
  parseInstrumentId,
  type Instrument,
  type InstrumentHighlight,
  type InstrumentId,
  type TextSpan,
  type Venue,
  type VenueCapabilities,
} from '@joseph/contracts';
import type {KeyValueStorage} from '@joseph/feature-registry';
import {ChevronDown, Search, Star} from 'lucide-react';
import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactElement,
  type ReactNode,
} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {
  GROUP_VENUES,
  MARKET_GROUPS,
  MARKET_GROUP_LABELS,
  marketGroupOf,
  marketTypeLabel,
  searchRank,
  venueAccess,
  type MarketGroup,
} from './markets';
import {Popover} from './popover';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {loadVenueCapabilities} from './venue-capabilities';

/** Maximum number of results shown. */
const MAX_RESULTS = 60;

/** Rows whose price and change are fetched (one batch request). */
const QUOTED_ROWS = 20;

/** Recent picks kept. */
const MAX_RECENTS = 20;

/** Storage key of the recent picks. */
export const RECENTS_KEY = 'joseph.search.recents';

/** Command that opens the symbol search, optionally with initial text. */
export const SYMBOL_SEARCH_COMMAND = 'symbol.search.open';

/** Command of the watchlist feature that stars or unstars an instrument. */
const WATCHLIST_TOGGLE_COMMAND = 'watchlist.toggle';

/** Venues whose listings are searched by name in the browser. */
const NAMED_VENUES: ReadonlySet<Venue> = new Set<Venue>([
  'twse',
  'tpex',
  'nasdaq',
  'nyse',
  'cboe',
  'treasury',
  'mock',
]);

/** Short venue badges on result rows. */
const VENUE_BADGES: Readonly<Record<Venue, string>> = {
  bybit: 'BYB',
  okx: 'OKX',
  coinbase: 'CB',
  kraken: 'KRK',
  deriv: 'DER',
  binance: 'BIN',
  hyperliquid: 'HL',
  lighter: 'LTR',
  bitget: 'BG',
  mexc: 'MEXC',
  twse: 'TWSE',
  tpex: 'TPEx',
  nasdaq: 'NSDQ',
  nyse: 'NYSE',
  cboe: 'CBOE',
  nse: 'NSE',
  treasury: 'UST',
  mock: 'DEMO',
};

/** Venue listings cached per runtime for name search. */
const directories = new WeakMap<
  TerminalRuntime,
  Map<Venue, Promise<readonly Instrument[]>>
>();

/**
 * Returns the full listing of a venue (cached; retried after a failure).
 * The engine answers within a second with the listings it has; names of
 * slower exchange listings are matched against this list.
 * @param runtime Runtime whose market client is asked.
 * @param venue Venue to list.
 * @return Instruments of the venue (at most 5,000).
 */
export function venueDirectory(
  runtime: TerminalRuntime,
  venue: Venue
): Promise<readonly Instrument[]> {
  let cache = directories.get(runtime);
  if (!cache) {
    cache = new Map();
    directories.set(runtime, cache);
  }
  let promise = cache.get(venue);
  if (!promise) {
    promise = runtime.clients.market
      .listInstruments({venue, limit: 5000})
      .then(list => list.instruments);
    // Forget a failed load (unless a newer one replaced it) so the next
    // search retries.
    const own = promise;
    promise.catch(() => {
      if (cache.get(venue) === own) cache.delete(venue);
    });
    cache.set(venue, promise);
  }
  return promise;
}

/**
 * Merges the engine's ranked matches with name matches from venue
 * listings. The engine's order is kept; listing matches it did not return
 * follow, best first, ties by group then symbol.
 * @param symbolHits Engine search results, best first per source.
 * @param listings Venue listings for name search (used only with a query).
 * @param query Search text.
 * @param group Selected group (`all` for every group).
 * @return At most `MAX_RESULTS` instruments.
 */
export function rankInstruments(
  symbolHits: readonly Instrument[],
  listings: readonly Instrument[],
  query: string,
  group: MarketGroup | 'all'
): Instrument[] {
  const inGroup = (instrument: Instrument) =>
    group === 'all' || marketGroupOf(instrument) === group;
  const seen = new Set<string>();
  const ranked: Instrument[] = [];
  for (const instrument of symbolHits) {
    if (!inGroup(instrument) || seen.has(instrument.instrument_id)) continue;
    seen.add(instrument.instrument_id);
    ranked.push(instrument);
  }
  if (query.trim()) {
    const order = MARKET_GROUPS.map(g => g.id);
    const extra = listings
      .filter(item => inGroup(item) && !seen.has(item.instrument_id))
      .map(instrument => ({instrument, rank: searchRank(instrument, query)}))
      .filter(
        (entry): entry is {instrument: Instrument; rank: number} =>
          entry.rank !== null
      )
      .sort(
        (a, b) =>
          a.rank - b.rank ||
          order.indexOf(marketGroupOf(a.instrument)) -
            order.indexOf(marketGroupOf(b.instrument)) ||
          a.instrument.display_symbol.localeCompare(b.instrument.display_symbol)
      );
    for (const {instrument} of extra) {
      if (seen.has(instrument.instrument_id)) continue;
      seen.add(instrument.instrument_id);
      ranked.push(instrument);
    }
  }
  return ranked.slice(0, MAX_RESULTS);
}

/**
 * Splits a text into plain and highlighted parts.
 * @param text Shown text.
 * @param spans Half-open code-point spans from the engine, in order.
 * @return Text with each span wrapped in `<mark>`; spans out of range are
 *     clipped and the text is returned unchanged without spans.
 */
export function highlightText(
  text: string,
  spans: readonly TextSpan[] | undefined
): ReactNode {
  if (!spans || spans.length === 0) return text;
  const chars = Array.from(text);
  const parts: ReactNode[] = [];
  let at = 0;
  for (const [rawStart, rawEnd] of spans) {
    const start = Math.max(at, Math.min(rawStart, chars.length));
    const end = Math.max(start, Math.min(rawEnd, chars.length));
    if (start > at) parts.push(chars.slice(at, start).join(''));
    if (end > start) {
      parts.push(<mark key={start}>{chars.slice(start, end).join('')}</mark>);
    }
    at = end;
  }
  if (at < chars.length) parts.push(chars.slice(at).join(''));
  return parts;
}

/**
 * Reads the recent picks.
 * @param storage Browser storage.
 * @return Instruments, newest first; nothing when storage is unreadable.
 */
export function readRecents(storage: KeyValueStorage): Instrument[] {
  try {
    const raw = storage.getItem(RECENTS_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    if (!Array.isArray(parsed)) return [];
    // Stored by `rememberRecent`; rows without an id are dropped.
    return (parsed as Instrument[]).filter(
      item => item && typeof item.instrument_id === 'string'
    );
  } catch {
    return [];
  }
}

/**
 * Records a pick as the newest recent one.
 * @param storage Browser storage.
 * @param instrument Picked instrument.
 * @return The recents after the pick, newest first.
 */
export function rememberRecent(
  storage: KeyValueStorage,
  instrument: Instrument
): Instrument[] {
  const next = [
    instrument,
    ...readRecents(storage).filter(
      item => item.instrument_id !== instrument.instrument_id
    ),
  ].slice(0, MAX_RECENTS);
  try {
    storage.setItem(RECENTS_KEY, JSON.stringify(next));
  } catch {
    // Storage may be full or blocked; recents are a convenience.
  }
  return next;
}

/**
 * Reads the initial text of a `symbol.search.open` request.
 * @param args Command argument: text, or an object with `text` or `key`.
 * @return The text, or an empty string.
 */
export function searchCommandText(args: unknown): string {
  if (typeof args === 'string') return args;
  if (args && typeof args === 'object') {
    const {text, key} = args as {text?: unknown; key?: unknown};
    if (typeof text === 'string') return text;
    if (typeof key === 'string') return key;
  }
  return '';
}

/**
 * Renders the instrument selector: a trigger showing the current symbol and
 * venue that opens the symbol search in a popover.
 * @param props Current instrument, change handler and whether this
 *     selector answers the `symbol.search.open` command (the top bar's
 *     does).
 * @return Selector.
 */
export function InstrumentSelector({
  instrumentId,
  onSelect,
  searchCommand = false,
}: {
  instrumentId: InstrumentId;
  onSelect: (id: InstrumentId) => void;
  searchCommand?: boolean;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const current = parseInstrumentId(instrumentId);
  const [open, setOpen] = useState(false);
  const [seed, setSeed] = useState({text: '', serial: 0});
  useEffect(() => {
    if (!searchCommand) return;
    try {
      return runtime.commands.register({
        id: SYMBOL_SEARCH_COMMAND,
        title: 'Search symbols',
        run: args => {
          setSeed(value => ({
            text: searchCommandText(args),
            serial: value.serial + 1,
          }));
          setOpen(true);
        },
      });
    } catch {
      // Another selector already answers the command.
      return undefined;
    }
  }, [runtime, searchCommand]);
  return (
    <Popover
      ariaLabel={t('Choose instrument')}
      testId="instrument-selector"
      className="instrument-trigger"
      open={open}
      onOpenChange={next => {
        if (next) setSeed(value => ({text: '', serial: value.serial + 1}));
        setOpen(next);
      }}
      label={
        <>
          <span className="instrument-trigger__symbol">
            {current.venueMarketId}
          </span>
          <span className="instrument-trigger__venue">
            {VENUE_NAMES[current.venue]}
          </span>
          <span className="sr-only">{t(', change instrument')}</span>
          <ChevronDown size={14} aria-hidden="true" />
        </>
      }
    >
      {close => (
        <InstrumentSearch
          key={seed.serial}
          initialQuery={seed.text}
          initialVenue={current.venue}
          demo={runtime.clients.demo}
          onPick={instrument => {
            rememberRecent(runtime.storage, instrument);
            onSelect(instrument.instrument_id);
            close();
          }}
        />
      )}
    </Popover>
  );
}

/** Last price and today's change of a result row. */
interface Quote {
  /** Last price as a decimal string, or null. */
  last: string | null;
  /** Change over 24 hours in percent, or null. */
  change: string | null;
}

/**
 * Renders one result row. Its tooltip explains a delay or a missing API
 * key, else shows the canonical id.
 * @param props Row data and handlers.
 * @return Option row.
 */
function InstrumentOption({
  item,
  optionId,
  active,
  capabilities,
  highlight,
  quote,
  starred,
  onPick,
  onStar,
  onHover,
}: {
  item: Instrument;
  optionId: string;
  active: boolean;
  capabilities: VenueCapabilities | null;
  highlight: InstrumentHighlight | undefined;
  quote: Quote | undefined;
  starred: boolean | null;
  onPick: (instrument: Instrument) => void;
  onStar: (instrument: Instrument) => void;
  onHover: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const venue = item.key.venue;
  const access = venueAccess(capabilities);
  const group = marketGroupOf(item);
  const listing = item.listing_exchange ?? null;
  const showListing =
    listing !== null && listing.toUpperCase() !== VENUE_BADGES[venue];
  const type = item.key.market_type;
  const names: ReactNode[] = [];
  if (item.name) names.push(highlightText(item.name, highlight?.name));
  if (item.local_name) {
    if (names.length > 0) names.push(' · ');
    names.push(highlightText(item.local_name, highlight?.local_name));
  }
  const unit =
    type === 'rate'
      ? t('Yield, %')
      : type === 'perp'
        ? t('{{settlement}}-settled', {settlement: item.key.settlement})
        : item.key.quote;
  const change = quote?.change ?? null;
  return (
    <div
      id={optionId}
      role="option"
      aria-selected={active}
      className="j-menu__item instrument-option"
      data-testid={`instrument-option-${item.instrument_id}`}
      data-group={group}
      data-active={active || undefined}
      title={
        access.missingCredentials ??
        (access.delay
          ? t(
              '{{delay}}: this deployment receives delayed data for {{venue}}',
              {delay: access.delay, venue: VENUE_NAMES[venue]}
            )
          : item.instrument_id)
      }
      onClick={() => void onPick(item)}
      onMouseMove={onHover}
    >
      <span className="instrument-option__symbol">
        {highlightText(item.display_symbol, highlight?.display_symbol)}
      </span>
      <span className="instrument-option__badges">
        <span
          className={`j-badge${venue === 'mock' ? ' j-badge--demo' : ''}`}
          title={VENUE_NAMES[venue]}
        >
          {VENUE_BADGES[venue]}
        </span>
        {showListing && (
          <span
            className="j-badge"
            title={t('Listed on {{listing}}', {listing})}
          >
            {listing}
          </span>
        )}
        {access.delay && (
          <span
            className="j-badge j-badge--sodium"
            data-testid="instrument-delayed"
          >
            {access.delay}
          </span>
        )}
        {access.missingCredentials && (
          <span
            className="j-badge j-badge--stale"
            data-testid="instrument-no-credentials"
          >
            {t('No API key')}
          </span>
        )}
      </span>
      <span className="instrument-option__quote" data-testid="instrument-quote">
        {quote?.last ? (
          <>
            <span className="j-num">{groupThousands(quote.last)}</span>
            <span
              className={`j-num ${change?.startsWith('-') ? 'j-neg' : 'j-pos'}`}
            >
              {formatSignedPct(change, 2)}
            </span>
          </>
        ) : null}
      </span>
      {starred !== null && (
        // An option holds no control of its own (a listbox row is one
        // target): the star is for the pointer, Shift+Enter for the
        // keyboard, and the option announces whether it is starred.
        <span
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm instrument-option__star"
          aria-hidden="true"
          data-starred={starred}
          title={
            starred
              ? t('Remove {{symbol}} from the watchlist', {
                  symbol: item.display_symbol,
                })
              : t('Add {{symbol}} to the watchlist', {
                  symbol: item.display_symbol,
                })
          }
          data-testid={`instrument-star-${item.instrument_id}`}
          onClick={event => {
            // Starring must not also pick the row.
            event.stopPropagation();
            onStar(item);
          }}
        >
          <Star
            size={14}
            aria-hidden="true"
            fill={starred ? 'currentColor' : 'none'}
          />
        </span>
      )}
      {starred && <span className="sr-only">{t(', in the watchlist')}</span>}
      {names.length > 0 && (
        <span className="instrument-option__name">{names}</span>
      )}
      <span className="instrument-option__id">{item.instrument_id}</span>
      <span className="instrument-option__meta">
        {marketTypeLabel(type)} · {unit}
      </span>
    </div>
  );
}

/**
 * Renders the search body: group tabs, venue filter, search box, recents
 * and results.
 * @param props Initial text and venue, DEMO mode and pick handler.
 * @return Search UI.
 */
function InstrumentSearch({
  initialQuery,
  initialVenue,
  demo,
  onPick,
}: {
  initialQuery: string;
  initialVenue: Venue;
  demo: boolean;
  onPick: (instrument: Instrument) => void;
}) {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const listboxId = useId();
  const watchlist = useStore(runtime.activeWatchlist);
  const [venues, setVenues] = useState<Venue[]>([initialVenue]);
  const [capabilities, setCapabilities] = useState<
    ReadonlyMap<Venue, VenueCapabilities>
  >(new Map());
  const [venue, setVenue] = useState<Venue | 'all'>(demo ? 'mock' : 'all');
  const [group, setGroup] = useState<MarketGroup | 'all'>('all');
  const [query, setQuery] = useState(initialQuery);
  const [hits, setHits] = useState<readonly Instrument[] | null>(null);
  const [highlights, setHighlights] = useState<
    Readonly<Record<string, InstrumentHighlight | undefined>>
  >({});
  const [listings, setListings] = useState<readonly Instrument[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [recents] = useState(() => readRecents(runtime.storage));
  const [active, setActive] = useState(0);
  const [quotes, setQuotes] = useState<Readonly<Record<string, Quote>>>({});
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const field = input.current;
    if (!field) return;
    field.focus();
    // Typed text continues after the seeded letter.
    field.setSelectionRange(field.value.length, field.value.length);
  }, []);
  useEffect(() => {
    loadVenueCapabilities(runtime)
      .then(map => {
        setCapabilities(map);
        const available = [...map.keys()];
        setVenues(available);
        // The chart's venue may not be enabled on this backend; searching it
        // would only fail, so fall back to every available venue.
        setVenue(current =>
          current === 'all' || available.includes(current) ? current : 'all'
        );
      })
      .catch(() => undefined);
  }, [runtime]);
  // The caller's own symbols rank first: recent picks, then the open list.
  const prefer = useMemo(
    () => [
      ...new Set([
        ...recents.map(item => item.instrument_id),
        ...watchlist.instrumentIds,
      ]),
    ],
    [recents, watchlist.instrumentIds]
  );
  // Venues the symbol search asks: the chosen venue, else the venues of
  // the selected group (so an empty query still lists, say, TWSE), else all.
  const searched = useMemo((): ReadonlyArray<Venue | undefined> => {
    if (venue !== 'all') return [venue];
    if (group === 'all') return [undefined];
    const wanted = new Set<string>([...GROUP_VENUES[group], 'mock']);
    const own = venues.filter(v => wanted.has(v));
    return own.length > 0 ? own : [undefined];
  }, [venue, group, venues]);
  // Symbol search on the engine, 150 ms after typing pauses.
  useEffect(() => {
    let alive = true;
    const timer = setTimeout(() => {
      const ready = new Map<Venue | undefined, readonly Instrument[]>();
      const marks = new Map<
        Venue | undefined,
        Record<string, InstrumentHighlight | undefined>
      >();
      const failures: string[] = [];
      let completed = 0;
      for (const source of searched) {
        void runtime.clients.market
          .listInstruments({
            venue: source,
            q: query.trim() || undefined,
            limit: 200,
            prefer,
          })
          .then(
            list => {
              if (!alive) return;
              ready.set(source, list.instruments);
              marks.set(source, list.highlights ?? {});
              setHits(searched.flatMap(item => ready.get(item) ?? []));
              setHighlights(Object.assign({}, ...marks.values()));
              setError(null);
            },
            (error: unknown) => {
              failures.push(
                error instanceof Error
                  ? error.message
                  : t('Source search failed')
              );
            }
          )
          .finally(() => {
            completed += 1;
            if (alive && completed === searched.length && ready.size === 0) {
              setHits([]);
              setError(failures.join('; ') || t('No source answered'));
            }
          });
      }
    }, 150);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `t` only feeds the failure fallback; a locale change must not re-fetch the search
  }, [runtime, searched, query, prefer]);
  // Name search over the listings of exchange venues, loaded only when a
  // name may be meant (non-Latin text, or few engine matches).
  const wantsNames =
    query.trim().length >= 2 &&
    ([...query].some(char => char.charCodeAt(0) > 127) ||
      (hits?.length ?? 0) < 8);
  const named = useMemo(
    () =>
      wantsNames
        ? venues.filter(
            v => NAMED_VENUES.has(v) && (venue === 'all' || venue === v)
          )
        : [],
    [venues, venue, wantsNames]
  );
  useEffect(() => {
    let alive = true;
    const ready = new Map<Venue, readonly Instrument[]>();
    setListings([]);
    for (const source of named) {
      void venueDirectory(runtime, source).then(
        list => {
          if (!alive) return;
          ready.set(source, list);
          setListings([...ready.values()].flat());
        },
        () => undefined
      );
    }
    return () => {
      alive = false;
    };
  }, [runtime, named]);
  const results = useMemo(
    () =>
      hits === null ? null : rankInstruments(hits, listings, query, group),
    [hits, listings, query, group]
  );
  const counts = useMemo(() => {
    const all = rankInstruments(hits ?? [], listings, query, 'all');
    const byGroup = new Map<MarketGroup, number>();
    for (const item of all) {
      const g = marketGroupOf(item);
      byGroup.set(g, (byGroup.get(g) ?? 0) + 1);
    }
    return byGroup;
  }, [hits, listings, query]);
  const showRecents = !query.trim() && recents.length > 0;
  const sections = useMemo(() => {
    const list = results ?? [];
    const found: Array<{
      key: string;
      label: string | null;
      items: Instrument[];
    }> = [];
    if (showRecents) {
      const own = recents.filter(
        item => group === 'all' || marketGroupOf(item) === group
      );
      if (own.length > 0) {
        found.push({key: 'recent', label: t('Recent'), items: own});
      }
    }
    const taken = new Set(
      found.flatMap(section => section.items.map(item => item.instrument_id))
    );
    const rest = list.filter(item => !taken.has(item.instrument_id));
    if (group !== 'all' || query.trim()) {
      found.push({key: 'results', label: null, items: rest});
      return found;
    }
    for (const g of MARKET_GROUPS) {
      if (g.id === 'all') continue;
      const id = g.id;
      const items = rest.filter(item => marketGroupOf(item) === id);
      if (items.length > 0) {
        found.push({key: id, label: MARKET_GROUP_LABELS[id], items});
      }
    }
    return found;
  }, [results, group, query, recents, showRecents, t]);
  const rows = useMemo(
    () => sections.flatMap(section => section.items),
    [sections]
  );
  const activeIndex = Math.min(active, Math.max(0, rows.length - 1));
  // Prices and today's change of the rows on screen, in one request.
  const quoted = useMemo(
    () =>
      rows
        .slice(0, QUOTED_ROWS)
        .map(item => item.instrument_id)
        .join(','),
    [rows]
  );
  useEffect(() => {
    const getSnapshots = runtime.clients.market.getSnapshots?.bind(
      runtime.clients.market
    );
    if (!quoted || !getSnapshots) return;
    let alive = true;
    const timer = setTimeout(() => {
      getSnapshots(quoted.split(',')).then(
        list => {
          if (!alive) return;
          const next: Record<string, Quote> = {};
          for (const snap of list.snapshots) {
            next[snap.instrument_id] = {
              last: snap.last ?? null,
              change: snap.change_24h_pct ?? null,
            };
          }
          setQuotes(previous => ({...previous, ...next}));
        },
        () => undefined
      );
    }, 120);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [runtime, quoted]);
  const canStar =
    watchlist.watchlistId !== null &&
    runtime.commands.list().some(c => c.id === WATCHLIST_TOGGLE_COMMAND);
  const starredIds = useMemo(
    () => new Set(watchlist.instrumentIds),
    [watchlist.instrumentIds]
  );
  const star = (instrument: Instrument) => {
    void runtime.commands
      .execute(WATCHLIST_TOGGLE_COMMAND, {
        instrumentId: instrument.instrument_id,
      })
      .catch(() => undefined);
  };
  const optionId = (index: number) => `${listboxId}-option-${index}`;
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (rows.length === 0) return;
      const delta = event.key === 'ArrowDown' ? 1 : -1;
      const next = (activeIndex + delta + rows.length) % rows.length;
      setActive(next);
      document
        .getElementById(optionId(next))
        ?.scrollIntoView?.({block: 'nearest'});
    } else if (event.key === 'Enter') {
      const row = rows[activeIndex];
      if (!row) return;
      event.preventDefault();
      if (event.shiftKey) {
        if (canStar) star(row);
      } else {
        onPick(row);
      }
    }
  };
  let index = -1;
  return (
    <div className="instrument-search">
      <div
        className="instrument-search__groups"
        role="tablist"
        aria-label={t('Market groups')}
      >
        {MARKET_GROUPS.map(g => (
          <button
            key={g.id}
            type="button"
            role="tab"
            aria-selected={group === g.id}
            className="instrument-search__group"
            data-testid={`market-group-${g.id}`}
            onClick={() => {
              setGroup(g.id);
              setActive(0);
            }}
          >
            {g.label}
            {g.id !== 'all' && counts.get(g.id) !== undefined && (
              <span className="instrument-search__count">
                {counts.get(g.id)}
              </span>
            )}
          </button>
        ))}
      </div>
      <div className="instrument-search__row">
        <label className="sr-only" htmlFor="venue-filter">
          {t('Venue')}
        </label>
        <select
          id="venue-filter"
          className="j-select"
          value={venue}
          // The options are `all` and the venues listed below.
          onChange={e => void setVenue(e.target.value as Venue | 'all')}
        >
          {!demo && <option value="all">{t('All venues')}</option>}
          {venues.map(v => (
            <option key={v} value={v}>
              {VENUE_NAMES[v]}
              {venueAccess(capabilities.get(v)).delay
                ? ` (${venueAccess(capabilities.get(v)).delay?.toLowerCase()})`
                : ''}
            </option>
          ))}
        </select>
      </div>
      <div className="instrument-search__field">
        <Search size={14} aria-hidden="true" />
        <input
          ref={input}
          className="j-input"
          placeholder={t(
            'Symbol, coin or name, e.g. BTC, bitcoin, binance:eth, 台積電'
          )}
          aria-label={t('Search instruments')}
          aria-controls={listboxId}
          aria-autocomplete="list"
          aria-activedescendant={
            rows.length > 0 ? optionId(activeIndex) : undefined
          }
          value={query}
          onChange={e => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {demo && (
        <p className="j-field__hint">
          {t(
            'Demo mode lists synthetic instruments on the demo venue: crypto perpetuals, a US stock, a US bond ETF, a TWSE stock, a TPEx bond ETF and the 10-year Treasury yield. Connect a market engine for real venues.'
          )}
        </p>
      )}
      {error && (
        <p className="j-field__error" role="alert">
          {error}
        </p>
      )}
      {/* The results scroll when they overflow, and a scrollable region
          must be focusable for keyboard users (axe
          scrollable-region-focusable): the options hold no tab stop of
          their own. */}
      <div
        id={listboxId}
        className="instrument-search__results"
        role="listbox"
        aria-label={t('Instruments')}
        tabIndex={0}
      >
        {sections.map(section => (
          <div
            key={section.key}
            className="instrument-search__section"
            role="group"
            aria-label={section.label ?? t('Results')}
            data-testid={
              section.label ? `market-section-${section.key}` : undefined
            }
          >
            {section.label && (
              <div className="instrument-search__heading" aria-hidden="true">
                {section.label}
              </div>
            )}
            {section.items.map(item => {
              index += 1;
              const at = index;
              return (
                <InstrumentOption
                  key={`${section.key}-${item.instrument_id}`}
                  item={item}
                  optionId={optionId(at)}
                  active={at === activeIndex}
                  capabilities={capabilities.get(item.key.venue) ?? null}
                  highlight={highlights[item.instrument_id]}
                  quote={quotes[item.instrument_id]}
                  starred={canStar ? starredIds.has(item.instrument_id) : null}
                  onPick={onPick}
                  onStar={star}
                  onHover={() => {
                    if (at !== activeIndex) setActive(at);
                  }}
                />
              );
            })}
          </div>
        ))}
        {results && rows.length === 0 && (
          <p className="j-muted instrument-search__empty">
            {query.trim()
              ? t('No instruments match “{{query}}”.', {query})
              : t('No instruments in this group on the connected venues.')}
          </p>
        )}
      </div>
      <p className="j-field__hint instrument-search__keys">
        {canStar
          ? t(
              '↑↓ move · Enter opens · Shift+Enter or ☆ stars · EXCHANGE: lists one venue'
            )
          : t('↑↓ move · Enter opens · EXCHANGE: lists one venue')}
      </p>
    </div>
  );
}
