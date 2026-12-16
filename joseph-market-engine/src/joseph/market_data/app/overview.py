# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Curated global market overview and single-call Bitcoin pulse.

The overview reads a fixed basket of canonical instruments across the
configured venues -- Binance perpetuals, TWSE stocks and ETFs, US
equities and ETFs, Deriv FX and gold reference quotes, and Treasury par
yields -- through the shared snapshot service, so every row carries the
contract ``MarketSnapshot`` provenance and stale flags. A venue that
cannot answer fails only its own row; the call still serves the rest.

The Bitcoin pulse wraps the Binance BTC quote with the CoinGecko global
summary (dominance and total market capitalization) and classifies the
combination with the risk bands ported from TradingMCP's
``bitcoin_market_service``: HIGH_RISK, OPPORTUNITY_WITH_CAUTION,
ALT_RISK, ALT_FAVORABLE, NEUTRAL, and UNKNOWN while a metric is missing.
Upstream failures are recorded and answered as partial results -- the
ported context-enrichment contract.

Coverage is stated, not assumed: ``COVERAGE_NOTES`` travels with every
response. In short, the TWSE and TPEx catalogs list no index
instruments, Deriv publishes no volume or 24h change for FX and no
USD/TWD pair, US rows are stale outside regular trading hours, and
Treasury par yields refresh once per session.
"""

import asyncio
import dataclasses
import decimal
from collections.abc import Callable
from collections.abc import Sequence
from typing import Annotated
from typing import Literal
from typing import Protocol
from typing import TypeAlias

import fastapi
import pydantic

from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import coingecko

BTC_INSTRUMENT = "binance:perp:BTCUSDT"
"""Instrument the Bitcoin pulse quotes for price, change and volume."""

_VOLATILE_PCT = decimal.Decimal("5")
"""Absolute 24h BTC move above which the market is directional."""
_DOMINANCE_HIGH_PCT = decimal.Decimal("55")
"""BTC market-cap share above which alts likely bleed."""
_DOMINANCE_LOW_PCT = decimal.Decimal("45")
"""BTC market-cap share below which the market favors alts."""
_SOFT_PCT = decimal.Decimal("-1.5")
"""24h BTC change below which BTC counts as soft."""
_FIRM_PCT = decimal.Decimal("1.5")
"""24h BTC change above which BTC counts as firm."""

RiskLabel: TypeAlias = Literal[
    "HIGH_RISK",
    "OPPORTUNITY_WITH_CAUTION",
    "ALT_RISK",
    "ALT_FAVORABLE",
    "NEUTRAL",
    "UNKNOWN",
]
"""Risk bands of the pulse assessment, ported from TradingMCP."""


@dataclasses.dataclass(frozen=True)
class BasketInstrument:
    """One curated instrument of the global basket.

    Attributes:
        instrument_id: Canonical ``venue:type:id`` text.
        label: Human label shown beside the row.
    """

    instrument_id: str
    label: str


@dataclasses.dataclass(frozen=True)
class BasketGroup:
    """One named group of the curated global basket.

    Attributes:
        id: Stable group id accepted by the basket override.
        label: Human label of the group.
        currency: Quote currency or unit of the group's prices.
        instruments: Curated instruments, in display order.
    """

    id: str
    label: str
    currency: str
    instruments: tuple[BasketInstrument, ...]


GLOBAL_BASKET: tuple[BasketGroup, ...] = (
    BasketGroup(
        id="crypto",
        label="Crypto (Binance USD-M perpetuals)",
        currency="USDT",
        instruments=(
            BasketInstrument("binance:perp:BTCUSDT", "BTC/USDT"),
            BasketInstrument("binance:perp:ETHUSDT", "ETH/USDT"),
            BasketInstrument("binance:perp:SOLUSDT", "SOL/USDT"),
            BasketInstrument("binance:perp:BNBUSDT", "BNB/USDT"),
        ),
    ),
    BasketGroup(
        id="taiwan",
        label="Taiwan (TWSE)",
        currency="TWD",
        instruments=(
            BasketInstrument("twse:etf:0050", "0050 TW50 ETF"),
            BasketInstrument("twse:stock:2330", "2330 TSMC"),
        ),
    ),
    BasketGroup(
        id="us",
        label="United States (equities and ETFs)",
        currency="USD",
        instruments=(
            BasketInstrument("nyse:etf:SPY", "SPY S&P 500 ETF"),
            BasketInstrument("nasdaq:etf:QQQ", "QQQ Nasdaq-100 ETF"),
            BasketInstrument("nasdaq:stock:AAPL", "AAPL Apple"),
            BasketInstrument("nasdaq:stock:MSFT", "MSFT Microsoft"),
            BasketInstrument("nasdaq:stock:NVDA", "NVDA NVIDIA"),
        ),
    ),
    BasketGroup(
        id="fx",
        label="FX and gold (Deriv reference quotes)",
        currency="pair",
        instruments=(
            BasketInstrument("deriv:spot:frxUSDJPY", "USD/JPY"),
            BasketInstrument("deriv:spot:frxEURUSD", "EUR/USD"),
            BasketInstrument("deriv:spot:frxXAUUSD", "XAU/USD gold"),
        ),
    ),
    BasketGroup(
        id="rates",
        label="US Treasury par yields",
        currency="percent",
        instruments=(
            BasketInstrument("treasury:rate:UST10Y", "UST 10Y"),
            BasketInstrument("treasury:rate:UST2Y", "UST 2Y"),
            BasketInstrument("treasury:rate:UST3M", "UST 3M"),
        ),
    ),
)
"""The curated global basket, in display order."""

COVERAGE_NOTES: tuple[str, ...] = (
    "The TWSE and TPEx catalogs list no index instruments; the 0050 "
    "TW50 ETF stands in for the broad market.",
    "Deriv publishes reference FX and gold quotes without volume or a "
    "24h change, and lists no USD/TWD pair.",
    "US rows come from the Alpaca iex feed and are stale outside "
    "regular trading hours.",
    "Treasury par yields refresh once per USBOND session and are stale "
    "between publications.",
    "Crypto rows are Binance USD-M perpetual quotes denominated in USDT.",
    "The Nasdaq.com screener and the Rust S&P 500 board feed the "
    "heatmaps, not this snapshot basket.",
)
"""Standing coverage notes shipped with every overview response."""


class SnapshotReader(Protocol):
    """Narrow snapshot read port consumed by the overview.

    Attributes:
        stale_after_ms: Age above which a snapshot is flagged stale.
    """

    stale_after_ms: int

    def now_ms(self) -> int:
        """Returns the reader's current time.

        Returns:
            UTC epoch milliseconds.
        """
        ...

    async def get_snapshot(
        self, instrument_id: instruments.InstrumentId | str
    ) -> market.MarketSnapshot:
        """Returns the latest snapshot of one instrument.

        Args:
            instrument_id: Canonical instrument id or its text.

        Returns:
            Snapshot with missing fields left ``None``.

        Raises:
            errors.ValidationFailedError: If the id is malformed.
            errors.NotFoundError: If the venue is not enabled.
        """
        ...


class GlobalMarketReader(Protocol):
    """Narrow CoinGecko global-summary port consumed by the pulse."""

    async def global_market(self) -> coingecko.GlobalMarket:
        """Downloads the global market summary.

        Returns:
            Dominance, capitalization, volume and coin-count figures.

        Raises:
            errors.RateLimitedError: While backing off after HTTP 429.
        """
        ...


class OverviewRow(pydantic.BaseModel):
    """One basket instrument: its snapshot, or its venue failure.

    Attributes:
        instrument_id: Canonical instrument id.
        label: Human label of the instrument.
        snapshot: Contract ``MarketSnapshot`` object with provenance and
            stale flags, or ``None`` when the venue failed.
        error: ``code`` and ``message`` of the venue failure, or
            ``None`` when the snapshot was served.
    """

    instrument_id: str
    label: str
    snapshot: dict[str, object] | None = None
    error: dict[str, str] | None = None


class OverviewGroup(pydantic.BaseModel):
    """One group of the curated global basket.

    Attributes:
        id: Stable group id.
        label: Human label of the group.
        currency: Quote currency or unit of the group's prices.
        rows: Per-instrument snapshots or failures, in basket order.
    """

    id: str
    label: str
    currency: str
    rows: list[OverviewRow]


class OverviewResponse(pydantic.BaseModel):
    """The curated global market overview.

    Attributes:
        as_of_ms: Response time, UTC epoch milliseconds.
        stale_after_ms: Staleness budget applied to the snapshots.
        groups: Basket groups with their rows, in display order.
        coverage: Standing notes on what the basket does not cover.
    """

    as_of_ms: int
    stale_after_ms: int
    groups: list[OverviewGroup]
    coverage: list[str]


class PulseQuote(pydantic.BaseModel):
    """The BTC quote section of the pulse.

    Attributes:
        instrument_id: Canonical instrument id quoted.
        price: Last price as a decimal string, or ``None``.
        change_24h_pct: 24h price change in percent, or ``None``.
        volume_24h_usd: 24h quote turnover (USDT as a USD proxy), or
            ``None``.
        feed_state: Provenance state of the quote.
        source: Data origin of the quote.
        as_of_ms: Observation time, UTC epoch milliseconds.
        stale: ``True`` when older than the staleness budget.
    """

    instrument_id: str
    price: str | None
    change_24h_pct: str | None
    volume_24h_usd: str | None
    feed_state: str
    source: str
    as_of_ms: int
    stale: bool


class PulseDominance(pydantic.BaseModel):
    """BTC and ETH shares of the total market cap.

    Attributes:
        btc_pct: BTC dominance in percent as a decimal string, or
            ``None``.
        eth_pct: ETH dominance in percent as a decimal string, or
            ``None``.
    """

    btc_pct: str | None
    eth_pct: str | None


class PulseTotalMarket(pydantic.BaseModel):
    """The total crypto market section of the pulse.

    Attributes:
        market_cap_usd: Total market capitalization in USD, or
            ``None``.
        change_24h_pct: Market-cap 24h change in percent, or ``None``.
        volume_24h_usd: 24h trading volume in USD, or ``None``.
        volume_change_24h_pct: Volume 24h change in percent, or None.
        active_cryptocurrencies: Number of tracked coins, or ``None``.
        updated_at_ms: CoinGecko update time in UTC epoch milliseconds,
            or ``None``.
    """

    market_cap_usd: str | None
    change_24h_pct: str | None
    volume_24h_usd: str | None
    volume_change_24h_pct: str | None
    active_cryptocurrencies: int | None
    updated_at_ms: int | None


class PulseAssessment(pydantic.BaseModel):
    """The ported risk assessment of the pulse.

    Attributes:
        label: Risk band; ``UNKNOWN`` while a metric is missing.
        summary: One-paragraph reasoning a caller can quote.
    """

    label: RiskLabel
    summary: str


class BitcoinPulse(pydantic.BaseModel):
    """The single-call Bitcoin market pulse.

    Attributes:
        as_of_ms: Response time, UTC epoch milliseconds.
        bitcoin: BTC quote section, or ``None`` when the venue failed.
        dominance: BTC and ETH market-cap shares, or ``None`` when
            CoinGecko is disabled or failed.
        total_market: Total market-cap section, or ``None`` likewise.
        assessment: Risk band and summary; ``UNKNOWN`` on missing
            metrics.
        errors: Upstream failures recorded instead of raised; the pulse
            is context enrichment and answers partially (the ported
            TradingMCP contract).
    """

    as_of_ms: int
    bitcoin: PulseQuote | None
    dominance: PulseDominance | None
    total_market: PulseTotalMarket | None
    assessment: PulseAssessment
    errors: list[str]


def classify_risk(
    btc_change_24h: decimal.Decimal,
    btc_dominance: decimal.Decimal,
    total_mcap_change_24h: decimal.Decimal,
) -> tuple[RiskLabel, str]:
    """Maps the BTC trend, dominance and breadth to a risk band.

    Bands ported from TradingMCP's ``bitcoin_market_service``: a BTC
    move over 5 percent in 24 hours is directional rather than noise;
    dominance above 55 percent means BTC is taking oxygen from alts,
    below 45 percent is the alt-favorable late-bull setup.

    Args:
        btc_change_24h: BTC 24h price change, in percent.
        btc_dominance: BTC share of the total market cap, in percent.
        total_mcap_change_24h: Total market-cap 24h change, in percent.

    Returns:
        The risk label and a one-paragraph summary a caller can quote.
    """
    volatile = abs(btc_change_24h) > _VOLATILE_PCT
    dom_high = btc_dominance > _DOMINANCE_HIGH_PCT
    dom_low = btc_dominance < _DOMINANCE_LOW_PCT
    if volatile and btc_change_24h < decimals.ZERO:
        return (
            "HIGH_RISK",
            f"BTC is down {abs(btc_change_24h):.1f}% in 24h - that's a "
            "meaningful move, not noise. Dominance at "
            f"{btc_dominance:.1f}% means alts are likely bleeding "
            "harder than the headline. Total crypto market cap is "
            f"{total_mcap_change_24h:+.1f}% on the day. Tight stops or "
            "sit-out on alt entries until BTC stabilizes.",
        )
    if volatile and btc_change_24h > decimals.ZERO:
        if dom_high:
            rotation = "BTC is leading, alts may lag this leg."
        elif dom_low:
            rotation = "alts probably ripping harder - late-bull behavior."
        else:
            rotation = "balanced rotation, both moving together."
        return (
            "OPPORTUNITY_WITH_CAUTION",
            f"BTC is up {btc_change_24h:.1f}% in 24h - a strong move. "
            f"Dominance at {btc_dominance:.1f}%: {rotation} "
            f"Total market cap {total_mcap_change_24h:+.1f}%.",
        )
    if dom_high and btc_change_24h < _SOFT_PCT:
        return (
            "ALT_RISK",
            f"BTC dominance high ({btc_dominance:.1f}%) AND BTC soft "
            f"({btc_change_24h:+.1f}%/24h) - the worst combo for "
            "altcoins. Capital is in BTC and BTC is not holding; alt "
            "longs face a double headwind regardless of setups.",
        )
    if dom_low and btc_change_24h > _FIRM_PCT:
        return (
            "ALT_FAVORABLE",
            f"BTC dominance low ({btc_dominance:.1f}%) and BTC up "
            f"{btc_change_24h:+.1f}% - a classic capital-rotation-into-"
            "alts pattern. Macro is permissive for strong alt setups.",
        )
    return (
        "NEUTRAL",
        f"BTC {btc_change_24h:+.1f}%/24h, dominance "
        f"{btc_dominance:.1f}%, total market cap "
        f"{total_mcap_change_24h:+.1f}%. No strong directional signal "
        "- individual chart setups carry most of the weight here.",
    )


def _assess(
    btc_change_24h: decimal.Decimal | None,
    btc_dominance: decimal.Decimal | None,
    total_mcap_change_24h: decimal.Decimal | None,
) -> PulseAssessment:
    """Classifies the pulse or reports the missing metrics.

    Args:
        btc_change_24h: BTC 24h price change, or ``None``.
        btc_dominance: BTC market-cap share, or ``None``.
        total_mcap_change_24h: Market-cap 24h change, or ``None``.

    Returns:
        The assessment; ``UNKNOWN`` while any metric is missing.
    """
    if (
        btc_change_24h is None
        or btc_dominance is None
        or total_mcap_change_24h is None
    ):
        return PulseAssessment(
            label="UNKNOWN",
            summary="Some metrics missing; cannot classify.",
        )
    label, summary = classify_risk(
        btc_change_24h, btc_dominance, total_mcap_change_24h
    )
    return PulseAssessment(label=label, summary=summary)


def _select_groups(basket: Sequence[str] | None) -> list[BasketGroup]:
    """Expands a basket override into curated groups.

    Args:
        basket: Group ids and canonical instrument ids to read, or
            ``None`` for the whole curated basket.

    Returns:
        Selected groups in basket order; instrument-id tokens collect
        into a trailing ``custom`` group. Blank tokens are ignored.

    Raises:
        errors.ValidationFailedError: On an unknown token, or on a
            basket that names nothing.
    """
    if basket is None:
        return list(GLOBAL_BASKET)
    by_id = {group.id: group for group in GLOBAL_BASKET}
    selected: list[BasketGroup] = []
    custom: list[BasketInstrument] = []
    seen: set[str] = set()
    for token in basket:
        name = token.strip()
        if not name or name in seen:
            continue
        seen.add(name)
        group = by_id.get(name)
        if group is not None:
            selected.append(group)
            continue
        try:
            instruments.InstrumentId.parse(name)
        except ValueError as err:
            raise errors.ValidationFailedError(
                f"unknown basket group or instrument {name!r}"
            ) from err
        custom.append(BasketInstrument(name, name))
    if custom:
        selected.append(
            BasketGroup(
                id="custom",
                label="Custom selection",
                currency="mixed",
                instruments=tuple(custom),
            )
        )
    if not selected:
        raise errors.ValidationFailedError("basket names no instrument")
    return selected


class OverviewService:
    """Curated global basket and Bitcoin pulse over configured venues.

    Attributes:
        market_data: Snapshot reader of the enabled venues.
        coins: CoinGecko global-summary reader, or ``None`` when the
            keyless source is disabled.
    """

    def __init__(
        self,
        market_data: SnapshotReader,
        coins: GlobalMarketReader | None = None,
    ) -> None:
        """Binds the readers.

        Args:
            market_data: Snapshot service of the enabled venues.
            coins: Optional CoinGecko global-summary source.
        """
        self.market_data = market_data
        self.coins = coins

    async def overview(
        self, basket: Sequence[str] | None = None
    ) -> OverviewResponse:
        """Reads the curated basket or an override of it.

        Args:
            basket: Group ids and canonical instrument ids to read;
                ``None`` reads the whole curated basket.

        Returns:
            Groups of rows carrying contract snapshots with provenance
            and stale flags, per-row failures, and the coverage notes.

        Raises:
            errors.ValidationFailedError: On an unknown basket token.
        """
        groups = _select_groups(basket)
        items: list[BasketInstrument] = []
        for group in groups:
            items.extend(group.instruments)
        results = await asyncio.gather(
            *(
                self.market_data.get_snapshot(item.instrument_id)
                for item in items
            ),
            return_exceptions=True,
        )
        now = self.market_data.now_ms()
        stale_after = self.market_data.stale_after_ms
        pending = iter(results)
        out: list[OverviewGroup] = []
        for group in groups:
            rows: list[OverviewRow] = []
            for item in group.instruments:
                result = next(pending)
                if isinstance(result, errors.JosephError):
                    rows.append(
                        OverviewRow(
                            instrument_id=item.instrument_id,
                            label=item.label,
                            error={
                                "code": result.code,
                                "message": result.message,
                            },
                        )
                    )
                elif isinstance(result, BaseException):
                    raise result
                else:
                    rows.append(
                        OverviewRow(
                            instrument_id=item.instrument_id,
                            label=item.label,
                            snapshot=result.to_contract(now, stale_after),
                        )
                    )
            out.append(
                OverviewGroup(
                    id=group.id,
                    label=group.label,
                    currency=group.currency,
                    rows=rows,
                )
            )
        return OverviewResponse(
            as_of_ms=now,
            stale_after_ms=stale_after,
            groups=out,
            coverage=list(COVERAGE_NOTES),
        )

    async def bitcoin_pulse(self) -> BitcoinPulse:
        """Reads the BTC quote and the CoinGecko global summary.

        Upstream failures are recorded in ``errors`` and answered as
        partial results: the pulse is context enrichment and does not
        raise for a venue problem (the ported TradingMCP contract).

        Returns:
            The BTC quote, dominance, total-market sections and the
            risk-band assessment.
        """
        now = self.market_data.now_ms()
        problems: list[str] = []
        quote: PulseQuote | None = None
        btc_change: decimal.Decimal | None = None
        try:
            snapshot = await self.market_data.get_snapshot(BTC_INSTRUMENT)
            btc_change = snapshot.change_24h_pct
            age = max(0, now - snapshot.as_of_ms)
            quote = PulseQuote(
                instrument_id=str(snapshot.instrument_id),
                price=decimals.format_optional(snapshot.last),
                change_24h_pct=decimals.format_optional(
                    snapshot.change_24h_pct
                ),
                volume_24h_usd=decimals.format_optional(
                    snapshot.turnover_24h_quote
                ),
                feed_state=snapshot.feed_state.value,
                source=snapshot.source,
                as_of_ms=snapshot.as_of_ms,
                stale=age > self.market_data.stale_after_ms,
            )
        except errors.JosephError as err:
            problems.append(f"bitcoin quote: {err.message}")
        summary: coingecko.GlobalMarket | None = None
        if self.coins is None:
            problems.append("CoinGecko global source is disabled")
        else:
            try:
                summary = await self.coins.global_market()
            except errors.JosephError as err:
                problems.append(f"CoinGecko global: {err.message}")
        dominance: PulseDominance | None = None
        total_market: PulseTotalMarket | None = None
        btc_dominance: decimal.Decimal | None = None
        mcap_change: decimal.Decimal | None = None
        if summary is not None:
            btc_dominance = summary.btc_dominance
            mcap_change = summary.total_market_cap_change_24h_usd
            dominance = PulseDominance(
                btc_pct=decimals.format_optional(summary.btc_dominance),
                eth_pct=decimals.format_optional(summary.eth_dominance),
            )
            total_market = PulseTotalMarket(
                market_cap_usd=decimals.format_optional(
                    summary.total_market_cap_usd
                ),
                change_24h_pct=decimals.format_optional(
                    summary.total_market_cap_change_24h_usd
                ),
                volume_24h_usd=decimals.format_optional(
                    summary.total_volume_usd
                ),
                volume_change_24h_pct=decimals.format_optional(
                    summary.volume_change_24h_usd
                ),
                active_cryptocurrencies=summary.active_cryptocurrencies,
                updated_at_ms=summary.updated_at_ms,
            )
        return BitcoinPulse(
            as_of_ms=now,
            bitcoin=quote,
            dominance=dominance,
            total_market=total_market,
            assessment=_assess(btc_change, btc_dominance, mcap_change),
            errors=problems,
        )


def build_router(
    service: OverviewService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the overview and Bitcoin pulse routes.

    Args:
        service: Overview service over the snapshot and CoinGecko
            readers.
        get_principal: Application bearer authentication dependency.

    Returns:
        Router serving ``/v1/overview`` and its Bitcoin pulse.
    """
    router = fastapi.APIRouter(prefix="/v1/overview", tags=["overview"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.get("")
    async def overview(
        principal: owner,
        basket: Annotated[str | None, fastapi.Query(max_length=400)] = None,
    ) -> OverviewResponse:
        """Reads the curated global basket or an override of it.

        Args:
            principal: Authenticated caller.
            basket: Comma-separated group ids (``crypto``, ``taiwan``,
                ``us``, ``fx``, ``rates``) and/or canonical instrument
                ids; absent reads the whole basket.

        Returns:
            Groups of rows with contract snapshots, provenance and
            stale flags, plus the standing coverage notes.

        Raises:
            errors.ValidationFailedError: On an unknown basket token
                (422).
        """
        del principal  # Unused.
        tokens = basket.split(",") if basket else None
        return await service.overview(tokens)

    @router.get("/bitcoin-pulse")
    async def bitcoin_pulse(principal: owner) -> BitcoinPulse:
        """Reads the single-call Bitcoin market pulse.

        Args:
            principal: Authenticated caller.

        Returns:
            BTC quote, dominance, total market and risk assessment;
            upstream failures are listed in ``errors``.
        """
        del principal  # Unused.
        return await service.bitcoin_pulse()

    return router
