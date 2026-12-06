# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Composition root: wires adapters to ports and builds the application.

This is the only module that imports adapters and the API together.
Run with ``uvicorn joseph_execution.bootstrap:create_application --factory
--port 8100``.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import logging
import time
from collections.abc import Callable

import fastapi

from joseph_execution.accounts import service as account_service
from joseph_execution.adapters import market_http
from joseph_execution.adapters import market_static
from joseph_execution.adapters import paper
from joseph_execution.adapters import resolver
from joseph_execution.adapters import shadow
from joseph_execution.adapters import step_up
from joseph_execution.adapters import vault
from joseph_execution.adapters.brokers import base as broker_base
from joseph_execution.adapters.brokers import catalog as broker_catalog
from joseph_execution.adapters.brokers import ibkr
from joseph_execution.adapters.brokers import sinopac
from joseph_execution.adapters.persistence import sql
from joseph_execution.adapters.persistence import writer_lock as writer_lock_lib
from joseph_execution.adapters.venues import catalog
from joseph_execution.adapters.venues import credentials as venue_credentials
from joseph_execution.adapters.venues import directory as venue_directory
from joseph_execution.adapters.venues import live as venue_live
from joseph_execution.api import app as api_app
from joseph_execution.api import services as api_services
from joseph_execution.audit import service as audit_service
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.oms import deployments
from joseph_execution.oms import kill_switch
from joseph_execution.oms import preview
from joseph_execution.oms import service as oms_service
from joseph_execution.oms import signal_intake
from joseph_execution.oms import simulators
from joseph_execution.platform import clock as clock_lib
from joseph_execution.platform import config
from joseph_execution.platform import logging as log_lib
from joseph_execution.platform import metrics as metrics_lib
from joseph_execution.platform import streams
from joseph_execution.ports import market as market_port
from joseph_execution.ports import services as service_ports
from joseph_execution.ports import trading as trading_port
from joseph_execution.reconciliation import live_streams
from joseph_execution.reconciliation import service as reconcile_service
from joseph_execution.risk import gateway as risk_gateway

_LOG = logging.getLogger(__name__)


@dataclasses.dataclass(slots=True)
class Container:
    """Every wired component of one engine (tests reach adapters through it).

    Attributes:
        settings: Settings the engine was built from.
        clock: Time source shared by every component.
        market: Market data gateway (HTTP, static demo or a test override).
        paper: Paper trading simulator.
        shadow: Shadow-mode recorder.
        registry: Adapter registry that resolves an account and mode to an
            adapter.
        services: Services the API layer calls.
        uow_factory: Unit of work factory of the engine's database.
        brokers: Securities broker adapters by broker code.
        live_streams: Private stream supervisor of crypto venue accounts.
        writer_lock: Cross-process writer lock of the database, once taken
            (``acquire_writer_lock``).
    """

    settings: config.Settings
    clock: service_ports.Clock
    market: market_port.MarketDataGateway
    paper: paper.PaperTradingAdapter
    shadow: shadow.ShadowAdapter
    registry: resolver.AdapterRegistry
    services: api_services.ApiServices
    uow_factory: sql.SqlUnitOfWorkFactory
    brokers: dict[str, broker_base.BrokerAdapter] = dataclasses.field(
        default_factory=dict
    )
    live_streams: live_streams.LiveStreamSupervisor | None = None
    writer_lock: writer_lock_lib.WriterLock | None = None


def broker_account_lookup(
    uow_factory: sql.SqlUnitOfWorkFactory, credential_vault: vault.AesGcmVault
) -> Callable[[str], str | None]:
    """Builds the Joseph account -> broker account number lookup.

    Args:
        uow_factory: Unit of work factory.
        credential_vault: Vault holding the sealed connection fields.

    Returns:
        Lookup returning ``None`` for unknown accounts, accounts without
        credentials, envelopes the vault cannot open and blank numbers.
    """

    def lookup(account_id: str) -> str | None:
        """Reads the sealed broker account number of an account.

        Args:
            account_id: Joseph account.

        Returns:
            Broker account number, or ``None`` when there is none.
        """
        with uow_factory() as uow:
            account = uow.accounts.get(account_id)
            if account is None or account.credential_id is None:
                return None
            envelope = uow.credentials.get(account.credential_id)
        if envelope is None:
            return None
        try:
            fields = credential_vault.open(envelope)
        except errors.ExecutionError:
            return None
        number = fields.get(account_service.BROKER_ACCOUNT_FIELD, "").strip()
        return number or None

    return lookup


def build_brokers(
    settings: config.Settings,
    market: market_port.MarketDataGateway,
    clock: service_ports.Clock,
    lookup: Callable[[str], str | None],
) -> dict[str, broker_base.BrokerAdapter]:
    """Creates the broker adapters with the deployment's gates.

    Args:
        settings: Settings; supplies the global LIVE gate, the per-broker
            enable flags and the connection settings.
        market: Market gateway.
        clock: Time source.
        lookup: Joseph account -> broker account number.

    Returns:
        Adapters by broker code.
    """
    sec = settings.securities
    sinopac_config = None
    if sec.sinopac_configured:
        if sec.sinopac_api_key is None or sec.sinopac_secret_key is None:
            raise AssertionError("sinopac_configured implies both keys")
        sinopac_config = sinopac.SinopacConfig(
            api_key=sec.sinopac_api_key,
            secret_key=sec.sinopac_secret_key,
            ca_path=sec.sinopac_ca_path,
            ca_password=sec.sinopac_ca_password,
            person_id=sec.sinopac_person_id,
            simulation=sec.sinopac_simulation,
        )
    return broker_catalog.build(
        live_trading_enabled=settings.live_trading_enabled,
        ibkr_config=ibkr.IbkrConfig(
            host=sec.ibkr_host,
            port=sec.ibkr_port,
            client_id=sec.ibkr_client_id,
            simulation=sec.ibkr_paper,
            short_selling=sec.ibkr_short_selling,
            readonly=sec.ibkr_readonly,
        ),
        ibkr_enabled=sec.ibkr_enabled,
        sinopac_config=sinopac_config,
        sinopac_enabled=sec.sinopac_enabled,
        market_data=market,
        clock=clock,
        account_lookup=lookup,
    )


# Order states in which a LIVE order may be at the broker and still produce
# events. RESERVED is left out: the order has not been sent yet.
_LIVE_OPEN = (
    enums.OrderState.SUBMITTING,
    enums.OrderState.ACKNOWLEDGED,
    enums.OrderState.PARTIALLY_FILLED,
    enums.OrderState.CANCEL_PENDING,
    enums.OrderState.UNKNOWN_RECONCILING,
)


async def pump_brokers(container: Container) -> int:
    """Binds accounts with working LIVE orders and applies broker events.

    Accounts with a LIVE order in a ``_LIVE_OPEN`` state (among the newest
    2,000 LIVE orders in those states; the database filters the mode, so
    an idle pass reads no row) are bound to their broker adapter first,
    so the adapter collects their events; then every queued event is
    applied through the order management service (OMS).

    Args:
        container: Wired engine.

    Returns:
        Events that changed OMS state.
    """
    brokers = container.brokers
    if not brokers:
        return 0
    with container.uow_factory() as uow:
        working = uow.orders.list(
            states=_LIVE_OPEN, mode=enums.OrderMode.LIVE, limit=2000
        )
        ids = {o.account_id for o in working}
        found = [uow.accounts.get(account_id) for account_id in sorted(ids)]
    for account in found:
        if account is not None and account.venue in brokers:
            brokers[account.venue].bind(account.account_id)
    applied = 0
    for adapter in brokers.values():
        for account_id in adapter.event_accounts():
            events = adapter.drain_events(account_id)
            if events:
                applied += await container.services.oms.apply_venue_events(
                    account_id, events
                )
    return applied


def build_container(
    settings: config.Settings,
    clock: service_ports.Clock | None = None,
    market: market_port.MarketDataGateway | None = None,
) -> Container:
    """Wires the execution engine.

    Also installs the logging configuration and creates the database
    engine for ``settings.database_url``.

    Args:
        settings: Settings.
        clock: Clock override (tests); ``None`` uses the system clock.
        market: Market gateway override (tests); ``None`` picks the gateway
            named by ``settings.market_gateway``.

    Returns:
        The wired components.
    """
    log_lib.install()
    the_clock = clock if clock is not None else clock_lib.SystemClock()
    id_gen = clock_lib.Uuid7Generator()
    engine = sql.create_engine(settings.database_url)
    uow_factory = sql.SqlUnitOfWorkFactory(engine)
    metrics = metrics_lib.MetricsRegistry()
    hub = streams.UserStreamHub(the_clock)
    if market is not None:
        gateway = market
    elif settings.market_gateway == "http":
        gateway = market_http.HttpMarketDataGateway(settings.market_url)
    else:
        gateway = market_static.StaticMarketDataGateway(the_clock)
    twd_cash = settings.securities.paper_twd_starting_cash
    # Both simulators share one quote cache. Real prices cost venue
    # requests, so resting orders reuse a recent quote; DEMO prices are
    # free and walk every tick.
    quotes = paper.QuoteCache(
        gateway,
        the_clock,
        settings.sim_quote_interval_ms
        if isinstance(gateway, market_http.HttpMarketDataGateway)
        else 0,
    )
    paper_adapter = paper.PaperTradingAdapter(
        gateway,
        the_clock,
        starting_equity=settings.paper_starting_equity,
        starting_cash={} if twd_cash is None else {"TWD": twd_cash},
        quotes=quotes,
    )
    shadow_adapter = shadow.ShadowAdapter(gateway, the_clock, quotes=quotes)
    credential_vault = vault.AesGcmVault(
        settings.vault_master_key, on_secret=log_lib.SECRETS.add
    )
    brokers = build_brokers(
        settings,
        gateway,
        the_clock,
        broker_account_lookup(uow_factory, credential_vault),
    )
    crypto = _live_adapters(settings, the_clock, uow_factory, credential_vault)
    registry = resolver.AdapterRegistry(
        paper_adapter, shadow_adapter, {**crypto, **brokers}
    )
    audit_log = audit_service.AuditLog(the_clock, id_gen)
    # One verifier for every step-up: AUTO_LIVE deployment consent and
    # account LIVE arming check codes identically.
    step_up_verifier = step_up.TotpStepUpVerifier(
        settings.step_up_totp_secret, the_clock
    )
    oms = oms_service.OmsService(
        uow_factory,
        risk_gateway.RiskGateway(),
        registry,
        gateway,
        audit_log,
        the_clock,
        id_gen,
        hub,
        metrics,
        preview.PreviewSigner(settings.preview_secret),
        oms_service.OmsSettings(
            live_trading_enabled=settings.live_trading_enabled,
            emergency_halt=settings.emergency_halt,
            queue_closed_market_orders=(
                settings.securities.closed_market_orders == "queue"
            ),
            twd_limit_factor=settings.securities.twd_limit_factor,
        ),
    )
    svc = api_services.ApiServices(
        settings=settings,
        clock=the_clock,
        uow_factory=uow_factory,
        oms=oms,
        accounts=account_service.AccountService(
            uow_factory,
            registry,
            gateway,
            credential_vault,
            audit_log,
            the_clock,
            id_gen,
            settings.paper_starting_equity,
            paper_twd_starting_cash=twd_cash,
            step_up=step_up_verifier,
            live_trading_enabled=settings.live_trading_enabled,
            live_arm_max_ms=settings.live_arm_max_ms,
        ),
        kill_switches=kill_switch.KillSwitchService(
            uow_factory, oms, audit_log, the_clock, hub
        ),
        deployments=deployments.DeploymentService(
            uow_factory,
            registry,
            audit_log,
            the_clock,
            id_gen,
            step_up_verifier,
            settings.live_trading_enabled,
        ),
        intake=signal_intake.SignalIntakeService(
            uow_factory, oms, gateway, audit_log, the_clock
        ),
        reconciler=reconcile_service.Reconciler(
            uow_factory, registry, oms, audit_log, the_clock, metrics
        ),
        audit=audit_log,
        hub=hub,
        metrics=metrics,
        resolver=registry,
    )
    return Container(
        settings,
        the_clock,
        gateway,
        paper_adapter,
        shadow_adapter,
        registry,
        svc,
        uow_factory,
        brokers=brokers,
        live_streams=live_streams.LiveStreamSupervisor(
            uow_factory, registry, oms, metrics, venues=tuple(crypto)
        ),
    )


def _live_adapters(
    settings: config.Settings,
    clock: service_ports.Clock,
    uow_factory: sql.SqlUnitOfWorkFactory,
    credential_vault: service_ports.CredentialVault,
) -> dict[str, trading_port.TradingAdapter]:
    """Builds the credentialed crypto venue adapters.

    Credentials are read from the vault per call; the global LIVE gate is
    passed down as a defense-in-depth check in front of every venue call.

    Args:
        settings: Settings.
        clock: Time source.
        uow_factory: Unit of work factory.
        credential_vault: Vault holding the sealed venue credentials.

    Returns:
        Adapters by venue.
    """
    venues = settings.venues
    return catalog.build_live_adapters(
        credentials=venue_credentials.VaultCredentialSource(
            uow_factory, credential_vault
        ),
        clock=clock,
        options=venue_live.VenueOptions(
            live_trading_enabled=settings.live_trading_enabled,
            timeout_s=venues.timeout_s,
            recv_window_ms=venues.recv_window_ms,
            market_slippage_bps=venues.market_slippage_bps,
        ),
        sandbox_venues=venues.sandbox_venues,
        directory=venue_directory.RepositoryOrderDirectory(uow_factory),
        urls=venues.urls,
    )


async def pump_simulators(container: Container) -> int:
    """Runs one paper and shadow simulator tick and applies the events.

    Args:
        container: Wired engine.

    Returns:
        Events that changed OMS state.
    """
    applied = 0
    for adapter in (container.paper, container.shadow):
        await adapter.tick()
        for account_id in adapter.account_ids():
            events = adapter.drain_events(account_id)
            if events:
                applied += await container.services.oms.apply_venue_events(
                    account_id, events
                )
    return applied


def background_jobs(container: Container) -> list[api_app.BackgroundTask]:
    """Builds the long-running loops.

    The simulator ticker, outbox worker, reconciler and broker event pump
    always run; the live stream supervisor runs only when live trading and
    venue streams are both enabled. Each loop survives its own failures.

    Args:
        container: Wired engine.

    Returns:
        Coroutine factories, one per loop.
    """
    settings = container.settings

    async def ticker() -> None:
        """Animates DEMO marks and matches simulated orders."""
        while True:
            # Isolation point: a failed tick is dropped; the next one retries.
            with contextlib.suppress(Exception):
                if isinstance(
                    container.market, market_static.StaticMarketDataGateway
                ):
                    container.market.walk(settings.demo_walk_bps)
                await pump_simulators(container)
            await asyncio.sleep(settings.tick_interval_ms / 1000)

    async def outbox() -> None:
        """Processes due outbox items every 0.5 seconds."""
        while True:
            # Isolation point: dispatch_pending already logs per-item
            # failures; anything else must not stop the worker.
            with contextlib.suppress(Exception):
                await container.services.oms.dispatch_pending()
            await asyncio.sleep(0.5)

    async def reconcile() -> None:
        """Runs a reconciliation pass every reconcile interval."""
        while True:
            await asyncio.sleep(settings.reconcile_interval_ms / 1000)
            try:
                await container.services.reconciler.run_once()
            except Exception:  # noqa: BLE001 - isolation point: logged with traceback; the next pass runs on schedule.
                _LOG.exception("reconciliation pass failed")

    async def broker_events() -> None:
        """Applies broker events every tick; resyncs brokers periodically."""
        interval = settings.securities.broker_resync_interval_ms / 1000
        last = time.monotonic()
        while True:
            await asyncio.sleep(settings.tick_interval_ms / 1000)
            try:
                if time.monotonic() - last >= interval:
                    last = time.monotonic()
                    for adapter in container.brokers.values():
                        await adapter.resync()
                await pump_brokers(container)
            except Exception:  # noqa: BLE001 - isolation point: logged with traceback; the pump retries on the next tick.
                _LOG.exception("broker event pump failed")

    jobs: list[api_app.BackgroundTask] = [
        ticker,
        outbox,
        reconcile,
        broker_events,
    ]
    supervisor = container.live_streams
    if (
        supervisor is not None
        and settings.live_trading_enabled
        and settings.venues.streams
    ):
        jobs.append(supervisor.run_forever)
    return jobs


def build_app(container: Container) -> fastapi.FastAPI:
    """Builds the application for a container.

    Background loops are attached only when ``settings.background_tasks``
    is set.

    Args:
        container: Wired engine.

    Returns:
        The FastAPI application.
    """
    jobs = (
        background_jobs(container)
        if container.settings.background_tasks
        else []
    )
    return api_app.create_app(container.services, jobs)


def acquire_writer_lock(container: Container) -> None:
    """Makes the container the only writer of its database.

    Takes the cross-process writer lock shared with the Rust service and
    keeps it on the container for the life of the process. Every serving
    entry point calls it before the application starts.

    Args:
        container: Wired engine.

    Raises:
        writer_lock_lib.WriterLockHeldError: When another Execution process
            (Python or Rust) is the writer of the database.
    """
    container.writer_lock = container.uow_factory.acquire_writer_lock()


def restore_simulators(container: Container) -> None:
    """Rebuilds the PAPER and SHADOW simulators from the database.

    Called once at start, after the writer lock is held and before any loop
    or request runs: the simulators then hold the stored positions, cash,
    pending settlements and working orders again, and pending cancels
    complete on the first tick.

    Args:
        container: Wired engine.
    """
    simulators.restore(
        container.uow_factory,
        {
            enums.OrderMode.PAPER: container.paper,
            enums.OrderMode.SHADOW: container.shadow,
        },
    )


def create_application() -> fastapi.FastAPI:
    """Builds the application from environment settings (uvicorn factory).

    Returns:
        The FastAPI application.
    """
    settings = config.from_env()
    _LOG.info("starting execution engine: %r", settings)
    container = build_container(settings)
    acquire_writer_lock(container)
    restore_simulators(container)
    return build_app(container)
