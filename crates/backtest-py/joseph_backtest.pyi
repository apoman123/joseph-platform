# SPDX-License-Identifier: MIT
"""Type stub of the Rust broker emulator bindings.

Documents are JSON text, exactly as ``joseph-backtest`` serializes them:
the Rust Market service builds and reads the same ones.
"""

__version__: str

class Session:
    """A Python strategy's run on the broker emulator."""

    def __init__(self, props: str, declared: str) -> None:
        """Starts a run.

        Args:
            props: ``Props`` JSON, as ``script_props`` returns it.
            declared: JSON object of the strategy's declared properties.
        """

    def begin_bar(
        self,
        index: int,
        time_ms: int,
        open: float,  # noqa: A002 - The bar field's name.
        high: float,
        low: float,
        close: float,
        volume: float,
        new_session: bool,
    ) -> None:
        """Starts a bar and fills what was ordered before it."""

    def next_stage(self) -> str | None:
        """Returns ``"close"`` while the strategy runs on the bar, then None."""

    def send(self, command: str) -> None:
        """Checks and sends a JSON command; raises ValueError when refused."""

    def send_target(
        self,
        side: str | None,
        quantity: float,
        comment: str,
        stop: float | None = None,
        target: float | None = None,
    ) -> None:
        """Sends an original ``entry(side, quantity)``, or ``close()``."""

    def cancel_original(self) -> bool:
        """Withdraws the waiting original-API entries; whether there was one."""

    @property
    def position_size(self) -> float:
        """Signed position."""

    @property
    def position_avg_price(self) -> float | None:
        """Average entry price, or None when flat."""

    @property
    def equity(self) -> float:
        """Equity marked at the bar's close."""

    @property
    def open_profit(self) -> float:
        """Open profit marked at the bar's close."""

    @property
    def net_profit(self) -> float:
        """Profit of the closed trades."""

    @property
    def commission_paid(self) -> float:
        """Commission paid so far."""

    @property
    def initial_capital(self) -> float:
        """Starting capital."""

    @property
    def open_trades(self) -> int:
        """Number of open trades."""

    @property
    def closed_trades(self) -> int:
        """Number of closed trades."""

    def default_qty(self, price: float) -> float:
        """Returns the default order size at ``price``."""

    def read(self, field: str) -> str:
        """Returns the JSON of pending, lots, trades, fills or props."""

    def finish(self) -> str:
        """Finishes the run and returns the JSON record the host verifies."""

def script_props(declared: str, settings: str, first_open: float) -> str:
    """Returns the ``Props`` JSON of a run; raises ValueError when refused."""

def run_settings(request: str) -> str:
    """Returns the ``RunSettings`` JSON of a run request.

    Args:
        request: JSON ``{"instrument", "strategy_properties",
            "initial_equity", "commission_bps", "slippage_bps"}``.
    """

def verify(request: str) -> str:
    """Verifies a record; returns ``{"strategy", "summary"}`` JSON."""

def check_command(command: str) -> None:
    """Checks a JSON command; raises ValueError when out of bounds."""

def new_sessions(times_ms: list[int], timeframe: str, timezone: str | None = None) -> list[bool]:
    """Marks the bars that open a trading session on the exchange's
    local day (an IANA ``timezone``; ``None`` is UTC)."""
