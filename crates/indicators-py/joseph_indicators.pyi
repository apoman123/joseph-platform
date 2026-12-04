# SPDX-License-Identifier: AGPL-3.0-only
"""Type stub of the Rust built-in indicator bindings.

Bars are a sequence of mappings or ``(time_ms, open, high, low, close[,
volume])`` tuples, or a mapping of equal-length columns. Missing batch and
step values are ``NaN``; colors are ``#rrggbbaa`` strings.
"""

from collections.abc import Iterable
from collections.abc import Mapping
from typing import Any
from typing import final

__version__: str

class IndicatorError(ValueError):
    """A request the Rust built-in indicators cannot accept."""

class UnknownIndicatorError(IndicatorError):
    """No built-in is registered under the ID."""

class UnknownInputError(IndicatorError):
    """The built-in declares no input with the ID."""

class InvalidInputError(IndicatorError):
    """An input value has the wrong type or is out of range."""

class InvalidBarError(IndicatorError):
    """An input bar is malformed."""

class InvalidTimeZoneError(IndicatorError):
    """The time zone does not parse."""

def ids() -> list[str]:
    """Returns the IDs of every built-in, sorted by display name."""

def spec(indicator_id: str) -> dict[str, Any]:
    """Returns the spec of one built-in as a dict."""

def specs() -> list[dict[str, Any]]:
    """Returns the specs of every built-in, sorted by display name."""

def validate(
    indicator_id: str, params: Mapping[str, object] | None = None
) -> dict[str, Any]:
    """Returns ``{"params": {...}, "offsets": {...}}`` after validation."""

def run_batch(
    indicator_id: str,
    bars: Iterable[object] | Mapping[str, Iterable[object]],
    params: Mapping[str, object] | None = None,
    *,
    interval_ms: int = 0,
    time_zone: str = "UTC",
    tzif: bytes | None = None,
) -> dict[str, Any]:
    """Returns plots, color overrides and drawings over all bars."""

@final
class Checkpoint:
    """A frozen copy of a stream's state, restorable any number of times."""

    @property
    def id(self) -> str:
        """ID of the built-in whose state this is."""

@final
class Stream:
    """Bar-by-bar state of one built-in."""

    def __init__(
        self,
        indicator_id: str,
        params: Mapping[str, object] | None = None,
        *,
        interval_ms: int = 0,
        time_zone: str = "UTC",
        tzif: bytes | None = None,
    ) -> None:
        """Starts a fresh stream of the built-in."""

    @property
    def id(self) -> str:
        """ID of the built-in this stream evaluates."""

    @property
    def plot_ids(self) -> list[str]:
        """Plot IDs in output order."""

    def update(self, bar: object) -> dict[str, Any]:
        """Consumes the next bar and returns its step dict."""

    def checkpoint(self) -> Checkpoint:
        """Returns an independent copy of the current state."""

    def restore(self, checkpoint: Checkpoint) -> None:
        """Replaces the current state with a copy of the checkpoint."""

    def drawings(self) -> list[dict[str, Any]]:
        """Returns the objects to draw after the latest update."""
