# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for configuration, auth, redaction, metrics, bus and storage."""

from __future__ import annotations

import logging
import pathlib
import threading

import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import events
from joseph.domain import instruments
from joseph.platform import auth
from joseph.platform import bus
from joseph.platform import config
from joseph.platform import db
from joseph.platform import metrics
from joseph.platform import redaction


def test_settings_from_env_parses_every_field() -> None:
    """JOSEPH_* variables are parsed, normalized and clamped."""
    settings = config.Settings.from_env(
        {
            "JOSEPH_DEV_TOKENS": "tok-a:tenant-01:user-01, tok-b:tenant-02:u2",
            "JOSEPH_SERVICE_TOKEN": "svc",
            "JOSEPH_EXECUTION_URL": "http://exec:8100/",
            "JOSEPH_CORS_ORIGINS": "http://a, http://b",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_ENABLED_VENUES": "binance, MEXC",
            "JOSEPH_POLL_INTERVAL_S": "0.1",
        }
    )
    assert [t.tenant_id for t in settings.dev_tokens] == [
        "tenant-01",
        "tenant-02",
    ]
    assert settings.execution_url == "http://exec:8100"
    assert settings.cors_origins == ("http://a", "http://b")
    assert settings.active_venues == (
        instruments.Venue.BINANCE,
        instruments.Venue.MEXC,
    )
    assert settings.poll_interval_s == 1.0


def test_overview_settings_parse_tenant_lists_with_their_sources() -> None:
    """Overview tenant lists split like other name lists; unset means off."""
    defaults = config.Settings.from_env({})
    assert defaults.rust_market_url is None
    assert defaults.binance_overview_tenants == ()
    assert defaults.nifty_overview_tenants == ()
    assert defaults.sp500_overview_tenants == ()
    assert defaults.sp500_members_file is None
    settings = config.Settings.from_env(
        {
            "JOSEPH_RUST_MARKET_URL": "http://127.0.0.1:8040",
            "JOSEPH_BINANCE_OVERVIEW_TENANTS": " tenant-01, ,tenant-02 ",
            "JOSEPH_NIFTY_OVERVIEW_TENANTS": "tenant-03",
            "JOSEPH_SP500_OVERVIEW_TENANTS": "tenant-04,",
            "JOSEPH_SP500_MEMBERS_FILE": "/run/joseph-sp500/members.csv",
        }
    )
    assert settings.rust_market_url == "http://127.0.0.1:8040"
    assert settings.binance_overview_tenants == ("tenant-01", "tenant-02")
    assert settings.nifty_overview_tenants == ("tenant-03",)
    assert settings.sp500_overview_tenants == ("tenant-04",)
    assert settings.sp500_members_file == "/run/joseph-sp500/members.csv"
    blank = config.Settings.from_env(
        {
            "JOSEPH_RUST_MARKET_URL": "",
            "JOSEPH_BINANCE_OVERVIEW_TENANTS": "",
            "JOSEPH_SP500_OVERVIEW_TENANTS": " , ",
            "JOSEPH_SP500_MEMBERS_FILE": "",
        }
    )
    assert blank.rust_market_url is None
    assert blank.sp500_overview_tenants == ()


@pytest.mark.parametrize(
    ("env", "message"),
    [
        (
            {"JOSEPH_BINANCE_OVERVIEW_TENANTS": "tenant-01"},
            "JOSEPH_BINANCE_OVERVIEW_TENANTS requires JOSEPH_RUST_MARKET_URL",
        ),
        (
            {"JOSEPH_NIFTY_OVERVIEW_TENANTS": "tenant-01"},
            "JOSEPH_NIFTY_OVERVIEW_TENANTS requires JOSEPH_RUST_MARKET_URL",
        ),
        (
            {"JOSEPH_SP500_OVERVIEW_TENANTS": "tenant-01"},
            "JOSEPH_SP500_OVERVIEW_TENANTS requires JOSEPH_SP500_MEMBERS_FILE",
        ),
        (
            {"JOSEPH_SP500_MEMBERS_FILE": "/run/joseph-sp500/members.csv"},
            "JOSEPH_SP500_MEMBERS_FILE requires JOSEPH_SP500_OVERVIEW_TENANTS",
        ),
    ],
)
def test_overview_settings_reject_a_half_configured_board(
    env: dict[str, str], message: str
) -> None:
    """A tenant list without its source, or the reverse, fails at startup.

    Args:
        env: Environment with one half of an overview configuration.
        message: Expected configuration error.
    """
    with pytest.raises(ValueError, match=message):
        config.Settings.from_env(env)


def test_trade_recording_settings_parse_with_bounds() -> None:
    """Trade recording, retention and archive variables are honored."""
    defaults = config.Settings.from_env({})
    assert defaults.trade_recording is True
    assert defaults.trade_bar_retention_days == 30.0
    assert defaults.binance_archive is True
    assert defaults.bitget_archive is True
    assert defaults.lighter_archive is True
    assert defaults.trade_archive_url is None
    settings = config.Settings.from_env(
        {
            "JOSEPH_TRADE_RECORDING": "false",
            "JOSEPH_TRADE_BAR_RETENTION_DAYS": "0.2",
            "JOSEPH_TRADE_RECORD_INSTRUMENTS": "bitget:perp:BTCUSDT, ",
            "JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS": "-3",
            "JOSEPH_TRADE_BACKFILL_MAX_CALLS": "7",
            "JOSEPH_TRADE_ARCHIVE_URL": "sqlite:///./var/trades.db",
            "JOSEPH_BINANCE_ARCHIVE": "0",
            "JOSEPH_BINANCE_ARCHIVE_DIR": "/data/vision",
            "JOSEPH_BITGET_ARCHIVE": "no",
            "JOSEPH_BITGET_ARCHIVE_DIR": "/data/bitget",
            "JOSEPH_LIGHTER_ARCHIVE": "off",
        }
    )
    assert settings.trade_recording is False
    assert settings.trade_bar_retention_days == 1.0
    assert settings.trade_record_instruments == ("bitget:perp:BTCUSDT",)
    assert settings.trade_record_max_instruments == 0
    assert settings.trade_backfill_max_calls == 7
    assert settings.trade_archive_url == "sqlite:///./var/trades.db"
    assert settings.binance_archive is False
    assert settings.binance_archive_dir == "/data/vision"
    assert settings.bitget_archive is False
    assert settings.bitget_archive_dir == "/data/bitget"
    assert settings.lighter_archive is False
    assert config.Settings.from_env(
        {"JOSEPH_LIGHTER_ARCHIVE": "on"}
    ).lighter_archive


def test_mexc_ws_format_defaults_to_protobuf() -> None:
    """``JOSEPH_MEXC_WS_FORMAT`` is protobuf unless json is chosen."""
    assert config.Settings.from_env({}).mexc_ws_format == "protobuf"
    chosen = config.Settings.from_env({"JOSEPH_MEXC_WS_FORMAT": " JSON "})
    assert chosen.mexc_ws_format == "json"
    with pytest.raises(ValueError, match="JOSEPH_MEXC_WS_FORMAT"):
        config.Settings.from_env({"JOSEPH_MEXC_WS_FORMAT": "gzip"})


def test_demo_only_restricts_to_mock() -> None:
    """DEMO deployments never construct real venue adapters."""
    settings = config.Settings.from_env({"JOSEPH_DEMO_ONLY": "true"})
    assert settings.active_venues == (instruments.Venue.MOCK,)


def test_live_data_feeds_exclude_mock() -> None:
    """Live defaults and legacy venue lists exclude synthetic market data."""
    assert (
        instruments.Venue.MOCK not in config.Settings.from_env({}).active_venues
    )
    legacy = config.Settings.from_env({"JOSEPH_ENABLED_VENUES": "binance,mock"})
    assert legacy.active_venues == (instruments.Venue.BINANCE,)


def test_settings_repr_redacts_secrets() -> None:
    """Tokens never appear in representations."""
    settings = config.Settings(
        dev_tokens=config.parse_dev_tokens("supersecret:t:u"),
        service_token="servicesecret",
    )
    text = repr(settings) + repr(settings.dev_tokens)
    assert "supersecret" not in text
    assert "servicesecret" not in text


def test_malformed_dev_tokens_are_rejected() -> None:
    """Entries must be token:tenant:user."""
    with pytest.raises(ValueError):
        config.parse_dev_tokens("only:two")


def test_authenticator_accepts_known_and_rejects_unknown() -> None:
    """Bearer tokens map to principals; others are 401."""
    authenticator = auth.TokenAuthenticator(
        config.parse_dev_tokens("tok:tenant-01:user-01")
    )
    principal = authenticator.authenticate_header("Bearer tok")
    assert principal.tenant_id == "tenant-01"
    assert principal.has_scope("strategy:write")
    for header in (None, "", "Basic tok", "Bearer ", "Bearer nope"):
        with pytest.raises(errors.UnauthenticatedError):
            authenticator.authenticate_header(header)


def test_redaction_scrubs_common_secret_shapes() -> None:
    """Tokens, keys and long hex blobs are removed."""
    text = redaction.redact(
        "Authorization: Bearer abc.def api_key=XYZ secret: s3cr3t "
        "sig=" + "ab" * 40
    )
    assert "abc.def" not in text
    assert "XYZ" not in text
    assert "s3cr3t" not in text
    assert "ab" * 40 not in text


def test_redacting_filter_applies_to_formatted_records(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """A careless log call cannot leak a token."""
    logger = logging.getLogger("joseph.test.redaction")
    handler = logging.Handler()
    records: list[logging.LogRecord] = []
    handler.emit = records.append  # type: ignore[method-assign,assignment]  # collect records instead of emitting them
    handler.addFilter(redaction.RedactingFilter())
    logger.addHandler(handler)
    try:
        logger.warning("headers %s", {"authorization": "Bearer leaked"})
    finally:
        logger.removeHandler(handler)
    assert "leaked" not in records[0].getMessage()


def test_metrics_render_prometheus_text() -> None:
    """Counters, gauges and histograms render in exposition format."""
    registry = metrics.MetricsRegistry()
    counter = registry.counter("joseph_x_total", "X.")
    counter.inc(venue="binance")
    counter.inc(2, venue="binance")
    registry.gauge("joseph_lag_ms", "Lag.").set(12.5, venue="mexc")
    registry.histogram("joseph_eval_seconds", "Eval.").observe(0.03)
    text = registry.render()
    assert "# TYPE joseph_x_total counter" in text
    assert 'joseph_x_total{venue="binance"} 3.0' in text
    assert 'joseph_lag_ms{venue="mexc"} 12.5' in text
    assert 'joseph_eval_seconds_bucket{le="+Inf"} 1' in text
    assert registry.counter("joseph_x_total", "X.") is counter
    with pytest.raises(TypeError):
        registry.gauge("joseph_x_total", "X.")
    with pytest.raises(ValueError):
        counter.inc(-1)


@pytest.mark.parametrize("kind", ["counter", "gauge"])
def test_metric_value_waits_for_the_writers_lock(kind: str) -> None:
    """``value()`` reads under the lock writers take, never mid-update."""
    registry = metrics.MetricsRegistry()
    metric = (
        registry.counter("joseph_c_total", "C.")
        if kind == "counter"
        else registry.gauge("joseph_g", "G.")
    )
    seen: list[float] = []
    reader = threading.Thread(target=lambda: seen.append(metric.value()))
    with metric._lock:
        reader.start()
        reader.join(timeout=0.2)
        blocked = reader.is_alive()
    reader.join(timeout=5)
    assert blocked
    assert seen == [0.0]


async def _failing_handler(event: events.DomainEvent) -> None:
    """Fails on every event, as a buggy subscriber would.

    Args:
        event: Published event.

    Raises:
        RuntimeError: Always.
    """
    raise RuntimeError(event.event_type)


async def test_event_bus_isolates_failing_handlers() -> None:
    """One failing handler does not block the others."""
    event_bus = bus.EventBus()
    seen: list[str] = []

    async def good(event: events.DomainEvent) -> None:
        """Records the event type in ``seen``.

        Args:
            event: Published event.
        """
        seen.append(event.event_type)

    event_bus.subscribe("x.happened", _failing_handler)
    unsubscribe = event_bus.subscribe("*", good)
    event = events.DomainEvent("x.happened", {}, "k1", 1)
    await event_bus.publish(event)
    assert seen == ["x.happened"]
    assert event_bus.failures == 1
    unsubscribe()
    await event_bus.publish(event)
    assert seen == ["x.happened"]


def test_outbox_is_idempotent_and_dead_letters() -> None:
    """Duplicate keys are ignored and exhausted rows go DEAD."""
    engine = db.create_engine("sqlite://")
    outbox = db.OutboxRepository(engine, max_attempts=2)
    event = events.DomainEvent("signal.created", {"a": 1}, "k", 5)
    with engine.begin() as connection:
        assert outbox.append(connection, "agg-1", "key-1", event)
        assert not outbox.append(connection, "agg-1", "key-1", event)
    pending = outbox.pending()
    assert len(pending) == 1
    assert pending[0].event.payload == {"a": 1}
    assert outbox.mark_failed(pending[0].seq, "timeout") == "PENDING"
    assert outbox.mark_failed(pending[0].seq, "timeout") == "DEAD"
    assert outbox.pending() == []


def test_outbox_rolls_back_with_business_transaction() -> None:
    """An aborted transaction leaves no outbox row."""
    engine = db.create_engine("sqlite://")
    outbox = db.OutboxRepository(engine)
    event = events.DomainEvent("x", {}, "k", 1)
    with pytest.raises(RuntimeError), engine.begin() as connection:
        outbox.append(connection, "agg", "key", event)
        raise RuntimeError("business failure")
    assert outbox.pending() == []


def test_outbox_delivery_marks_row() -> None:
    """Delivered rows leave the pending set."""
    engine = db.create_engine("sqlite://")
    outbox = db.OutboxRepository(engine)
    with engine.begin() as connection:
        outbox.append(
            connection, "agg", "key", events.DomainEvent("x", {}, "k", 1)
        )
    outbox.mark_delivered(outbox.pending()[0].seq)
    assert outbox.pending() == []


def test_inbox_deduplicates_per_consumer() -> None:
    """Each consumer processes a key once."""
    inbox = db.InboxRepository(db.create_engine("sqlite://"))
    assert inbox.try_mark("alerts", "k1", 1)
    assert not inbox.try_mark("alerts", "k1", 2)
    assert inbox.try_mark("forwarder", "k1", 3)
    assert inbox.processed("alerts") == ["k1"]


def test_file_database_creates_parent_directory(
    tmp_path: pathlib.Path,
) -> None:
    """A file SQLite URL in a missing directory creates it and the file."""
    nested = tmp_path / "nested"
    path = nested / "market.db"
    assert not nested.exists()
    engine = db.create_engine(f"sqlite:///{path}")
    assert nested.is_dir()
    assert path.is_file()
    assert engine.url.database == str(path)


def test_manual_clock_never_goes_backwards() -> None:
    """The manual clock rejects negative steps."""
    with pytest.raises(ValueError):
        clock_lib.ManualClock(5).advance(-1)


def test_data_feed_file_loads_keys_with_environment_precedence(
    tmp_path: pathlib.Path,
) -> None:
    """Local data-feed files work without importing execution credentials.

    Args:
        tmp_path: Temporary directory holding a synthetic dotenv file.
    """
    env_file = tmp_path / "market.env"
    env_file.write_text(
        'JOSEPH_ALPACA_KEY_ID="file-key"\n'
        "JOSEPH_ALPACA_SECRET_KEY='file-secret'\n"
        "JOSEPH_ALPACA_FEED=iex\n"
        "JOSEPH_SERVICE_TOKEN=execution-only-secret\n"
        "JOSEPH_LIVE_TRADING_ENABLED=true\n",
        encoding="utf-8",
    )
    source = {"JOSEPH_MARKET_ENV_FILE": str(env_file)}
    loaded = config.Settings.from_env(source)
    assert loaded.alpaca_key_id == "file-key"
    assert loaded.alpaca_secret_key == "file-secret"
    assert instruments.Venue.NASDAQ in loaded.active_venues
    assert loaded.service_token is None
    assert "JOSEPH_LIVE_TRADING_ENABLED" not in config.data_feed_environment(
        source
    )
    assert "file-secret" not in repr(loaded)
    overridden = config.Settings.from_env(
        {**source, "JOSEPH_ALPACA_KEY_ID": "shell-key"}
    )
    assert overridden.alpaca_key_id == "shell-key"
    assert overridden.alpaca_secret_key == "file-secret"
    assert source == {"JOSEPH_MARKET_ENV_FILE": str(env_file)}


def test_data_feed_file_preserves_literal_secret_and_rejects_missing_file(
    tmp_path: pathlib.Path,
) -> None:
    """Do not interpolate secret values or silently ignore an unreadable file.

    Args:
        tmp_path: Temporary directory holding a synthetic dotenv file.
    """
    env_file = tmp_path / "market.env"
    env_file.write_text(
        "JOSEPH_ALPACA_KEY_ID=key\n"
        "JOSEPH_ALPACA_SECRET_KEY='literal-${TOKEN}'\n",
        encoding="utf-8",
    )
    settings = config.Settings.from_env(
        {"JOSEPH_MARKET_ENV_FILE": str(env_file)}
    )
    assert settings.alpaca_secret_key == "literal-${TOKEN}"
    with pytest.raises(ValueError, match="JOSEPH_MARKET_ENV_FILE"):
        config.Settings.from_env(
            {"JOSEPH_MARKET_ENV_FILE": str(tmp_path / "missing.env")}
        )
