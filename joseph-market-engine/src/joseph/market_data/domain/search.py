# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Symbol-search ranking shared by both Market services.

The Rust Market service ports this module line by line
(``crates/market-core/src/search.rs``) and both are checked against the
same goldens (``crates/market-engine/fixtures/v1/search-cases.json``), so
``/v1/instruments`` answers alike. docs/WATCHLISTS_AND_SEARCH.md describes
the rules for users.

A query is folded before it is compared: letters are upper-cased and their
accents dropped (``Itaúsa`` reads ``ITAUSA``), and separators (spaces and
punctuation) are ignored, so ``sp 500``, ``SP500`` and ``S&P 500`` read the
same. An ``EXCHANGE:`` prefix (``binance:btc``) keeps one venue, and a
market type after it (``binance:perp:btc``) one product type. Matches rank
in tiers, best first:

0. the query is a ticker: the native id, display symbol or the coin of a
   Hyperliquid builder-dex market (``TSLA`` of ``xyz/TSLA``);
1. the query is the base asset (``ETH`` finds ``ETHUSDT``);
2. the query is a coin's name (``bitcoin``);
3. a ticker starts with the query;
4. a coin's name starts with the query (three letters or more);
5. the name, or a word of it onwards, starts with the query (``mahindra
   bank`` finds "Kotak Mahindra Bank");
6. a ticker contains the query;
7. the name contains the query, or a coin's name does (three letters or
   more);
8. every word of a query of two words or more is found somewhere: a
   ticker, a name, the venue, the market type or the listing exchange, in
   any order (``usdt btc``, ``binance eth``);
9. one or two letters off a ticker or coin name (one edit below seven
   letters, two from seven; insert, delete, change or swap neighbours),
   also while still typing (``RELAIN``); 10 for a word of the name.

Within a tier the caller's own symbols (``prefer``: watchlists, recents)
come first, then by status (tradable first), coin size (``size_order`` of
the coin table), base length closest to the query, quote (USDT, USDC, USD,
...), venue order, native id and instrument id. Without query text every
row is tier 0, so an ``EXCHANGE:`` prefix alone lists that venue's biggest
coins first.
"""

from __future__ import annotations

import dataclasses
import functools
import importlib.resources
import json
from collections.abc import Sequence
from typing import TypeAlias

from joseph.domain import instruments

STATUS_ORDER = {
    "TRADING": 0,
    "PRE_LAUNCH": 1,
    "HALTED": 2,
    "UNKNOWN": 3,
    "DELISTED": 4,
}
"""Rank of each status: tradable instruments first, delisted last."""

QUOTE_ORDER = ("USDT", "USDC", "USD", "FDUSD", "EUR", "BTC", "ETH")
"""Preferred quote assets of otherwise equal matches."""

PREFERRED_TIER_LIMIT = 8
"""Worst tier at which the caller's own symbols are lifted first."""

MAX_PREFER = 500
"""Most ``prefer`` ids a search considers."""

_UNACCENT = {
    **dict.fromkeys("ÀÁÂÃÄÅĀĂĄ", "A"),
    **dict.fromkeys("ÇĆĈĊČ", "C"),
    **dict.fromkeys("ĎĐ", "D"),
    **dict.fromkeys("ÈÉÊËĒĔĖĘĚ", "E"),
    **dict.fromkeys("ĜĞĠĢ", "G"),
    **dict.fromkeys("ĤĦ", "H"),
    **dict.fromkeys("ÌÍÎÏĨĪĬĮİ", "I"),
    "Ĵ": "J",
    "Ķ": "K",
    **dict.fromkeys("ĹĻĽĿŁ", "L"),
    **dict.fromkeys("ÑŃŅŇ", "N"),
    **dict.fromkeys("ÒÓÔÕÖØŌŎŐ", "O"),
    **dict.fromkeys("ŔŖŘ", "R"),
    **dict.fromkeys("ŚŜŞŠ", "S"),
    **dict.fromkeys("ŢŤŦ", "T"),
    **dict.fromkeys("ÙÚÛÜŨŪŬŮŰŲ", "U"),
    "Ŵ": "W",
    **dict.fromkeys("ÝŶŸ", "Y"),
    **dict.fromkeys("ŹŻŽ", "Z"),
}
"""Upper-case accented Latin letters and their plain letter."""

_SEPARATORS = frozenset(
    " 　，、。：；／（）－·・–—‘’“”«»"  # noqa: RUF001 - full-width punctuation is the point.
)
"""Non-ASCII characters read as separators, like ASCII punctuation."""

Span: TypeAlias = list[int]
"""Half-open ``[start, end)`` span in code points."""

Highlight: TypeAlias = dict[str, list[Span]]
"""Matched spans per field (``display_symbol``, ``name``, ``local_name``)."""


@dataclasses.dataclass(frozen=True, slots=True)
class SearchRow:
    """The searchable fields of one instrument.

    Attributes:
        instrument_id: Canonical id text.
        venue: Venue value, e.g. ``binance``.
        market_type: Market type value, e.g. ``perp``.
        venue_market_id: Native id, e.g. ``BTCUSDT``.
        canonical_base: Base asset, e.g. ``BTC``.
        quote: Quote asset, e.g. ``USDT``.
        display_symbol: Human-facing symbol.
        name: English issuer or series name, or empty.
        local_name: Name in the listing market's language, or empty.
        status: Contract status, e.g. ``TRADING``.
        asset_class: Contract asset class, e.g. ``CRYPTO``.
        listing_exchange: Exchange that lists a security, or empty.
    """

    instrument_id: str
    venue: str
    market_type: str
    venue_market_id: str
    canonical_base: str
    quote: str
    display_symbol: str
    name: str = ""
    local_name: str = ""
    status: str = "TRADING"
    asset_class: str = "CRYPTO"
    listing_exchange: str = ""


@dataclasses.dataclass(frozen=True, slots=True)
class Query:
    """A parsed search query.

    Attributes:
        venue: Venue of an ``EXCHANGE:`` prefix, or None.
        market_type: Market type after the venue prefix, or None.
        text: The remaining search text, stripped.
    """

    venue: str | None
    market_type: str | None
    text: str


@dataclasses.dataclass(frozen=True, slots=True, eq=False)
class CoinTable:
    """Coin names and size order (``coin_names.json``).

    Attributes:
        names: Names by upper-case ticker.
        size_order: Biggest coins first.
    """

    names: dict[str, tuple[str, ...]]
    size_order: tuple[str, ...]


@functools.cache
def coin_table() -> CoinTable:
    """Loads the bundled coin table once.

    Returns:
        The table that ``tools/coin_names.py`` wrote.
    """
    text = (
        importlib.resources.files("joseph.market_data.domain")
        .joinpath("coin_names.json")
        .read_text(encoding="utf-8")
    )
    document = json.loads(text)
    return CoinTable(
        names={
            ticker: tuple(names) for ticker, names in document["names"].items()
        },
        size_order=tuple(document["size_order"]),
    )


def _is_separator(char: str) -> bool:
    """Tells whether a character separates words.

    Args:
        char: One character.

    Returns:
        True for ASCII characters other than letters and digits, and for
        the listed non-ASCII spaces and punctuation.
    """
    if char.isascii():
        return not char.isalnum()
    return char in _SEPARATORS


def fold(text: str) -> tuple[str, list[int]]:
    """Upper-cases a text and drops accents, keeping each char's origin.

    Args:
        text: Original text.

    Returns:
        The folded text and, per folded character, the index of the
        original character it came from.
    """
    chars: list[str] = []
    origins: list[int] = []
    for index, char in enumerate(text):
        for upper in char.upper():
            chars.append(_UNACCENT.get(upper, upper))
            origins.append(index)
    return "".join(chars), origins


def compact(text: str) -> str:
    """Folds a text and drops its separators.

    Args:
        text: Original text.

    Returns:
        Upper-case letters and digits (and other non-separators) only.
    """
    folded, _ = fold(text)
    return "".join(char for char in folded if not _is_separator(char))


def words(text: str) -> list[str]:
    """Splits a text into compact words.

    Args:
        text: Original text.

    Returns:
        The folded words between separators, in order.
    """
    folded, _ = fold(text)
    found: list[str] = []
    current: list[str] = []
    for char in folded:
        if _is_separator(char):
            if current:
                found.append("".join(current))
                current = []
        else:
            current.append(char)
    if current:
        found.append("".join(current))
    return found


def parse_query(text: str | None) -> Query:
    """Splits an ``EXCHANGE:`` and a market-type prefix off a query.

    Args:
        text: Raw search text.

    Returns:
        The prefixes (None when absent or not a venue or market type)
        and the remaining text. ``binance:perp:BTCUSDT`` reads as venue
        ``binance``, type ``perp`` and text ``BTCUSDT``.
    """
    rest = (text or "").strip()
    venues = {venue.value for venue in instruments.Venue}
    types = {kind.value for kind in instruments.MarketType}
    head, colon, tail = rest.partition(":")
    if not colon or head.strip().lower() not in venues:
        return Query(None, None, rest)
    venue = head.strip().lower()
    rest = tail.strip()
    head, colon, tail = rest.partition(":")
    if colon and head.strip().lower() in types:
        return Query(venue, head.strip().lower(), tail.strip())
    return Query(venue, None, rest)


def edits(left: str, right: str) -> int:
    """Counts the edits between two texts (optimal string alignment).

    Args:
        left: One text.
        right: The other text.

    Returns:
        Inserts, deletes, changes and swaps of neighbours that turn one
        into the other.
    """
    rows, cols = len(left), len(right)
    table = [[0] * (cols + 1) for _ in range(rows + 1)]
    for i in range(rows + 1):
        table[i][0] = i
    for j in range(cols + 1):
        table[0][j] = j
    for i in range(1, rows + 1):
        for j in range(1, cols + 1):
            cost = 0 if left[i - 1] == right[j - 1] else 1
            best = min(
                table[i - 1][j] + 1,
                table[i][j - 1] + 1,
                table[i - 1][j - 1] + cost,
            )
            if (
                i > 1
                and j > 1
                and left[i - 1] == right[j - 2]
                and left[i - 2] == right[j - 1]
            ):
                best = min(best, table[i - 2][j - 2] + 1)
            table[i][j] = best
    return table[rows][cols]


def _missing(needle: str, word: str) -> int:
    """Counts the query letters a word lacks (a bound on the edits).

    Each insert or change supplies at most one missing letter, so a word
    that lacks more letters than the edits allowed cannot be a typo; this
    skips most words before ``edits`` runs.

    Args:
        needle: Compact query.
        word: Candidate word.

    Returns:
        Letters of the query, counted with repeats, that the word lacks.
    """
    return sum(
        max(0, needle.count(char) - word.count(char)) for char in set(needle)
    )


@functools.lru_cache(maxsize=100_000)
def _close(word: str, needle: str, most: int) -> bool:
    """Tells whether a word is a typo of the query (cached per word).

    Args:
        word: Compact candidate word.
        needle: Compact query.
        most: Largest number of edits allowed.

    Returns:
        True when the word, or its start as long as the query, is at most
        ``most`` edits away.
    """
    size = len(needle)
    if len(word) + most < size:
        return False
    if (
        abs(len(word) - size) <= most
        and _missing(needle, word) <= most
        and edits(word, needle) <= most
    ):
        return True
    start = word[:size]
    return (
        len(word) > size
        and _missing(needle, start) <= most
        and edits(start, needle) <= most
    )


@dataclasses.dataclass(frozen=True, slots=True)
class _Fields:
    """The folded forms of a row that ranking compares.

    Attributes:
        tickers: Compact native id, display symbol, base and the coin of a
            builder-dex market (``TSLA`` of ``xyz/TSLA``).
        coins: Compact names of the base coin (crypto rows only).
        names: Original non-empty names.
        compact_names: Compact names.
        name_suffixes: Compact names from each of their words onwards.
        name_words: Compact words of the names, four characters or more.
        venue: Upper-case venue.
        market_type: Upper-case market type.
        listing_exchange: Compact listing exchange, or empty.
        base_length: Length of the compact base asset.
    """

    tickers: tuple[str, str, str, str]
    coins: tuple[str, ...]
    names: tuple[str, ...]
    compact_names: tuple[str, ...]
    name_suffixes: tuple[str, ...]
    name_words: tuple[str, ...]
    venue: str
    market_type: str
    listing_exchange: str
    base_length: int


@functools.lru_cache(maxsize=200_000)
def _fields(row: SearchRow, coins: CoinTable) -> _Fields:
    """Folds the searchable fields of a row once.

    Args:
        row: Row.
        coins: Coin table.

    Returns:
        The folded fields, cached because catalogues repeat across searches.
    """
    names = tuple(name for name in (row.name, row.local_name) if name)
    suffixes: list[str] = []
    name_words: list[str] = []
    for name in names:
        parts = words(name)
        suffixes.extend("".join(parts[start:]) for start in range(len(parts)))
        name_words.extend(part for part in parts if len(part) >= 4)
    coin_names = (
        coins.names.get(row.canonical_base.upper(), ())
        if row.asset_class == "CRYPTO"
        else ()
    )
    base = compact(row.canonical_base)
    return _Fields(
        tickers=(
            compact(row.venue_market_id),
            compact(row.display_symbol),
            base,
            compact(row.venue_market_id.rsplit("/", 1)[-1]),
        ),
        coins=tuple(compact(name) for name in coin_names),
        names=names,
        compact_names=tuple(compact(name) for name in names),
        name_suffixes=tuple(suffixes),
        name_words=tuple(name_words),
        venue=row.venue.upper(),
        market_type=row.market_type.upper(),
        listing_exchange=compact(row.listing_exchange),
        base_length=len(base),
    )


def _word_found(word: str, fields: _Fields) -> bool:
    """Tells whether one query word is found in a row.

    Args:
        word: Compact query word.
        fields: Folded fields of the row.

    Returns:
        True when a ticker, name or coin name contains it, or it is the
        venue, the market type or the listing exchange (three letters of
        the venue suffice).
    """
    texts = (*fields.tickers, *fields.compact_names, *fields.coins)
    return (
        any(word in text for text in texts)
        or word in (fields.venue, fields.market_type)
        or (len(word) >= 3 and fields.venue.startswith(word))
        or (bool(fields.listing_exchange) and word == fields.listing_exchange)
    )


def _typo_tier(needle: str, fields: _Fields) -> int | None:
    """Returns the typo tier of a row.

    Args:
        needle: Compact query.
        fields: Folded fields of the row.

    Returns:
        9 for a ticker or coin name, 10 for a word of a name, else None.
        Only queries of four letters or more (A to Z) qualify.
    """
    if len(needle) < 4 or not (needle.isascii() and needle.isalpha()):
        return None
    most = 2 if len(needle) >= 7 else 1
    if any(
        _close(word, needle, most) for word in (*fields.tickers, *fields.coins)
    ):
        return 9
    if any(_close(word, needle, most) for word in fields.name_words):
        return 10
    return None


def tier(  # noqa: PLR0911 - One tier ladder reads best as one function.
    needle: str, query_words: Sequence[str], fields: _Fields
) -> int | None:
    """Returns the match tier of a row.

    Args:
        needle: Compact query; empty matches every row at tier 0.
        query_words: Compact words of the query.
        fields: Folded fields of the row.

    Returns:
        Tier, lower is better (see the module docstring), or None when
        the row does not match.
    """
    if not needle:
        return 0
    native, display, base, tail = fields.tickers
    long_query = len(needle) >= 3
    if needle in (native, display, tail):
        return 0
    if needle == base:
        return 1
    if needle in fields.coins:
        return 2
    if any(ticker.startswith(needle) for ticker in fields.tickers):
        return 3
    if long_query and any(coin.startswith(needle) for coin in fields.coins):
        return 4
    if any(suffix.startswith(needle) for suffix in fields.name_suffixes):
        return 5
    if needle in native or needle in display:
        return 6
    if any(needle in name for name in fields.compact_names) or (
        long_query and any(needle in coin for coin in fields.coins)
    ):
        return 7
    if len(query_words) >= 2 and all(
        _word_found(word, fields) for word in query_words
    ):
        return 8
    return _typo_tier(needle, fields)


def _spans(text: str, needle: str, query_words: Sequence[str]) -> list[Span]:
    """Finds the spans of a field that a query matched.

    Args:
        text: Original field text.
        needle: Compact query.
        query_words: Compact query words.

    Returns:
        The first occurrence of the whole compact query, else of each query
        word, mapped back to the original text, sorted and merged.
    """
    folded, origins = fold(text)
    kept = [
        (char, origins[index])
        for index, char in enumerate(folded)
        if not _is_separator(char)
    ]
    hay = "".join(char for char, _ in kept)
    found: list[Span] = []
    for target in [needle] if needle in hay else query_words:
        start = hay.find(target)
        if start >= 0:
            end = start + len(target) - 1
            found.append([kept[start][1], kept[end][1] + 1])
    found.sort()
    merged: list[Span] = []
    for span in found:
        if merged and span[0] <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], span[1])
        else:
            merged.append(span)
    return merged


def highlight(row: SearchRow, text: str) -> Highlight:
    """Returns the matched spans of a row's displayed fields.

    Args:
        row: Row.
        text: Query text without prefixes.

    Returns:
        Spans per field; fields without a match are left out.
    """
    needle = compact(text)
    query_words = words(text)
    fields = (
        ("display_symbol", row.display_symbol),
        ("name", row.name),
        ("local_name", row.local_name),
    )
    result: Highlight = {}
    for field, value in fields:
        spans = _spans(value, needle, query_words) if value and needle else []
        if spans:
            result[field] = spans
    return result


@dataclasses.dataclass(frozen=True, slots=True)
class SearchResult:
    """Ranked matches of one search.

    Attributes:
        indices: Positions of the matching rows in the input, best first.
        highlights: Matched spans by instrument id, or None when the query
            had no text.
    """

    indices: list[int]
    highlights: dict[str, Highlight] | None


def search(
    rows: Sequence[SearchRow],
    query: Query,
    *,
    venue_order: Sequence[str],
    market_type: str | None = None,
    prefer: Sequence[str] = (),
    limit: int = 500,
    coins: CoinTable | None = None,
) -> SearchResult:
    """Filters and ranks rows for a parsed query.

    Args:
        rows: Candidate rows.
        query: Parsed query; its prefixes filter the rows.
        venue_order: Configured venues, best first (a tie breaker).
        market_type: Market-type filter of the request, or None.
        prefer: The caller's own instrument ids (watchlists, recents);
            only the first ``MAX_PREFER`` count.
        limit: Most results.
        coins: Coin table, or None for the bundled one.

    Returns:
        The best ``limit`` matches and their highlights.
    """
    table = coins or coin_table()
    needle = compact(query.text)
    query_words = words(query.text)
    preferred = set(prefer[:MAX_PREFER])
    venue_rank = {venue: index for index, venue in enumerate(venue_order)}
    sizes = {coin: index for index, coin in enumerate(table.size_order)}
    keyed = []
    for index, row in enumerate(rows):
        if (
            (query.venue is not None and row.venue != query.venue)
            or (
                query.market_type is not None
                and row.market_type != query.market_type
            )
            or (market_type is not None and row.market_type != market_type)
        ):
            continue
        fields = _fields(row, table)
        found = tier(needle, query_words, fields)
        if found is None:
            continue
        lifted = (
            row.instrument_id in preferred and found <= PREFERRED_TIER_LIMIT
        )
        crypto = row.asset_class == "CRYPTO"
        quote = row.quote.upper()
        key = (
            0 if lifted else 1,
            found,
            STATUS_ORDER.get(row.status, 3),
            sizes.get(row.canonical_base.upper(), len(sizes))
            if crypto
            else len(sizes),
            abs(fields.base_length - len(needle)) if needle else 0,
            QUOTE_ORDER.index(quote)
            if quote in QUOTE_ORDER
            else len(QUOTE_ORDER),
            venue_rank.get(row.venue, len(venue_rank)),
            row.venue_market_id.upper(),
            row.instrument_id,
        )
        keyed.append((key, index))
    keyed.sort()
    indices = [index for _, index in keyed[:limit]]
    if not needle:
        return SearchResult(indices, None)
    highlights = {}
    for index in indices:
        spans = highlight(rows[index], query.text)
        if spans:
            highlights[rows[index].instrument_id] = spans
    return SearchResult(indices, highlights)
