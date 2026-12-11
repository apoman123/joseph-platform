# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Symbol-search ranking on the recorded fixture catalogue."""

from __future__ import annotations

import json
import pathlib
from typing import Any

import pytest

from joseph.market_data.domain import search

_GOLDENS = (
    pathlib.Path(__file__).resolve().parents[4]
    / "crates"
    / "market-engine"
    / "fixtures"
    / "v1"
    / "search-cases.json"
)


def _goldens() -> dict[str, Any]:
    """Loads the recorded catalogue and cases.

    Returns:
        The goldens document.
    """
    document: dict[str, Any] = json.loads(_GOLDENS.read_text("utf-8"))
    return document


def _rows() -> list[search.SearchRow]:
    """Builds the fixture catalogue.

    Returns:
        Search rows in load order.
    """
    return [search.SearchRow(**fields) for fields in _goldens()["catalogue"]]


def _ids(
    text: str,
    *,
    prefer: tuple[str, ...] = (),
    market_type: str | None = None,
    limit: int = 500,
) -> list[str]:
    """Ranks the catalogue for a query.

    Args:
        text: Search text.
        prefer: The caller's own instrument ids.
        market_type: Market-type filter.
        limit: Most results.

    Returns:
        Ranked instrument ids.
    """
    rows = _rows()
    result = search.search(
        rows,
        search.parse_query(text),
        venue_order=_goldens()["venue_order"],
        market_type=market_type,
        prefer=prefer,
        limit=limit,
    )
    return [rows[index].instrument_id for index in result.indices]


def test_goldens_match_the_ranking() -> None:
    """The recorded goldens are what the Python ranking answers now."""
    rows = _rows()
    document = _goldens()
    for case in document["cases"]:
        result = search.search(
            rows,
            search.parse_query(case["q"]),
            venue_order=document["venue_order"],
            market_type=case.get("market_type"),
            prefer=case.get("prefer", []),
            limit=case.get("limit", 500),
        )
        assert [rows[i].instrument_id for i in result.indices] == case["ids"], (
            case["q"]
        )
        assert result.highlights == case["highlights"], case["q"]


def test_exact_ticker_then_base_then_prefix() -> None:
    """An exact ticker beats a base match, which beats a ticker prefix."""
    found = _ids("btc")
    assert found[0] == "hyperliquid:perp:BTC"
    assert found.index("binance:perp:BTCUSDT") < found.index(
        "binance:perp:BTCDOMUSDT"
    )
    assert found.index("binance:spot:BTCUSDT") < found.index(
        "binance:spot:BTCUSDC"
    )
    assert found.index("binance:spot:BTCUSDC") < found.index(
        "binance:spot:BTCEUR"
    )


@pytest.mark.parametrize(
    ("text", "first"),
    [
        ("bitcoin", "binance:perp:BTCUSDT"),
        ("ethereum", "binance:perp:ETHUSDT"),
        ("Bitcoin Cash", "binance:perp:BCHUSDT"),
        ("chainlink", "binance:perp:LINKUSDT"),
    ],
)
def test_coin_names_find_their_coins(text: str, first: str) -> None:
    """A coin's name finds its pairs."""
    assert _ids(text)[0] == first


def test_word_order_and_punctuation_do_not_matter() -> None:
    """Separators are ignored and words match in any order."""
    expected = _ids("btcusdt")[:4]
    for text in ("btc/usdt", "BTC-USDT", "usdt btc", " BTC USDT "):
        assert _ids(text)[:4] == expected, text
    assert _ids("s&p 500") == _ids("sp500") == ["cboe:etf:SPLG"]
    assert _ids("apple nasdaq") == ["nasdaq:stock:AAPL"]


def test_accents_and_typos_are_tolerated() -> None:
    """Accents fold away; one or two letters off still match."""
    assert _ids("ITAÚ UNIBANCO") == _ids("itau unibanco") == ["nyse:stock:ITUB"]
    assert _ids("relaince") == ["nyse:stock:RS"]
    assert _ids("bitcon")[0] == "binance:perp:BTCUSDT"
    assert _ids("teslaa") == ["nasdaq:stock:TSLA"]
    assert "nasdaq:stock:TSLA" not in _ids("tes1a")


def test_exchange_prefix_keeps_one_venue_biggest_first() -> None:
    """``EXCHANGE:`` keeps a venue; alone it lists the biggest coins first."""
    browse = _ids("binance:")
    assert browse[:2] == ["binance:perp:BTCUSDT", "binance:spot:BTCUSDT"]
    assert all(item.startswith("binance:") for item in browse)
    assert browse.index("binance:perp:ETHUSDT") < browse.index(
        "binance:perp:SOLUSDT"
    )
    assert browse[-1] == "binance:spot:LUNAUSDT"
    assert _ids("OKX: eth") == ["okx:spot:ETH-USDT"]
    assert _ids("binance:perp:BTCUSDT")[0] == "binance:perp:BTCUSDT"
    assert _ids("nowhere:btc") == []
    assert all(
        item.startswith("binance:spot:") for item in _ids("binance:spot:")
    )


def test_own_symbols_come_first() -> None:
    """The caller's symbols lead the matches, but never add non-matches."""
    assert _ids("sol", prefer=("bitget:perp:SOLUSDT",))[0] == (
        "bitget:perp:SOLUSDT"
    )
    assert _ids("sol")[0] == "binance:perp:SOLUSDT"
    assert "nyse:stock:KB" not in _ids("btc", prefer=("nyse:stock:KB",))


def test_filters_and_limits() -> None:
    """Market-type filters and limits apply after ranking."""
    spot = _ids("btc", market_type="spot")
    assert spot and all(":spot:" in item for item in spot)
    assert _ids("btc", limit=3) == _ids("btc")[:3]
    assert _ids("binance:perp:btc", market_type="spot") == []


def test_highlights_map_back_to_the_original_text() -> None:
    """Spans are code points of the shown text, separators included."""
    rows = [
        search.SearchRow(
            instrument_id="okx:spot:BTC-USDT",
            venue="okx",
            market_type="spot",
            venue_market_id="BTC-USDT",
            canonical_base="BTC",
            quote="USDT",
            display_symbol="BTC-USDT",
        ),
        search.SearchRow(
            instrument_id="nyse:stock:ITUB",
            venue="nyse",
            market_type="stock",
            venue_market_id="ITUB",
            canonical_base="ITUB",
            quote="USD",
            display_symbol="ITUB",
            name="Itaú Unibanco",
            asset_class="EQUITY",
        ),
    ]
    assert search.highlight(rows[0], "btcusdt") == {"display_symbol": [[0, 8]]}
    assert search.highlight(rows[0], "usdt btc") == {
        "display_symbol": [[0, 3], [4, 8]]
    }
    assert search.highlight(rows[1], "itau") == {"name": [[0, 4]]}
    assert search.highlight(rows[1], "bitcoin") == {}
    result = search.search(
        rows, search.parse_query("btc"), venue_order=["okx", "nyse"]
    )
    assert result.highlights == {
        "okx:spot:BTC-USDT": {"display_symbol": [[0, 3]]}
    }
    empty = search.search(rows, search.parse_query(""), venue_order=[])
    assert empty.highlights is None
    assert len(empty.indices) == 2


def test_folding_and_edits() -> None:
    """Folding keeps origins; the edit count swaps neighbours in one step."""
    assert search.fold("Straße") == ("STRASSE", [0, 1, 2, 3, 4, 4, 5])
    assert search.compact("S&P 500") == "SP500"
    assert search.words("Kotak-Mahindra  Bank") == ["KOTAK", "MAHINDRA", "BANK"]
    assert search.edits("RELIANCE", "RELAINCE") == 1
    assert search.edits("ABC", "") == 3
    assert search.parse_query("Binance : perp : btc") == search.Query(
        "binance", "perp", "btc"
    )
    assert search.parse_query("xyz:tsla") == search.Query(
        None, None, "xyz:tsla"
    )


def test_coin_table_is_bundled() -> None:
    """The coin table loads and orders the biggest coins first."""
    table = search.coin_table()
    assert table.size_order[:2] == ("BTC", "ETH")
    assert "Bitcoin" in table.names["BTC"]
    assert "Ethereum" in table.names["ETH"]
