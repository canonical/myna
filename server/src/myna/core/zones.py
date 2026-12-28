"""Regions of the backend for the profiler (``.kb/profiling.md``).

``with zone("name"):`` times a block and ``mark("name")`` stamps a moment.
Nothing is written unless ``MYNA_PROFILE_DIR`` names a directory: then this
process appends JSON lines to its own file there, stamped with
``time.monotonic_ns`` (``CLOCK_MONOTONIC``), the clock the Rust daemon stamps
with too, so the two share one timeline. Otherwise a zone is one shared
do-nothing context manager. A ``tracy_client`` built by hand, when present
and no directory is named, gets the zones as Tracy's.
"""

from __future__ import annotations

import json
import os
import threading
import time
from contextlib import AbstractContextManager
from pathlib import Path
from types import TracebackType
from typing import IO

try:
    from tracy_client import ScopedZone as _TracyZone

    _TRACY = True
except ImportError:
    _TRACY = False

_SINK: IO[str] | None = None
_DIR = os.environ.get("MYNA_PROFILE_DIR")
if _DIR:
    _NAME = os.environ.get("MYNA_PROFILE_NAME", "backend")
    Path(_DIR).mkdir(parents=True, exist_ok=True)
    _FD = os.open(
        Path(_DIR, f"{_NAME}-{os.getpid()}.jsonl"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600
    )
    _SINK = os.fdopen(_FD, "w", buffering=1, encoding="utf-8")


class _Null:
    __slots__ = ()

    def __enter__(self) -> None:
        return None

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        return None


_NULL = _Null()


def _write(name: str, start: int, duration: int) -> None:
    if _SINK is not None:
        _SINK.write(
            json.dumps(
                {
                    "p": os.getpid(),
                    "t": threading.get_native_id(),
                    "n": name,
                    "s": start,
                    "d": duration,
                }
            )
            + "\n"
        )


class _Zone:
    __slots__ = ("name", "start")

    def __init__(self, name: str) -> None:
        self.name = name
        self.start = 0

    def __enter__(self) -> None:
        self.start = time.monotonic_ns()

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        _write(self.name, self.start, time.monotonic_ns() - self.start)


def zone(name: str) -> AbstractContextManager[None]:
    if _SINK is not None:
        return _Zone(name)
    return _TracyZone(name) if _TRACY else _NULL


def mark(name: str) -> None:
    if _SINK is not None:
        _write(name, time.monotonic_ns(), 0)
