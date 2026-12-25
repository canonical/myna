"""The end of an utterance's audio, told to the adapter while it decodes.

A streaming adapter reads its audio between decodes, so a commit that arrives
during a draft decode waits for the draft to end. The transport sets the
session's `FinishSignal` the moment the commit (or the end of the stream)
reaches it; a draft that only feeds the screen then has nothing to wait for
and can be abandoned: the final text is decoded next.
"""

from __future__ import annotations

import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from contextvars import ContextVar


class FinishSignal:
    """Set once, from any thread; hooks run when it is, or at once if it was."""

    def __init__(self) -> None:
        self._event = threading.Event()
        self._lock = threading.Lock()
        self._hooks: list[Callable[[], None]] = []

    def is_set(self) -> bool:
        return self._event.is_set()

    def set(self) -> None:
        with self._lock:
            self._event.set()
            hooks = list(self._hooks)
        for hook in hooks:
            hook()

    @contextmanager
    def on_set(self, hook: Callable[[], None]) -> Iterator[None]:
        with self._lock:
            self._hooks.append(hook)
            already = self._event.is_set()
        if already:
            hook()
        try:
            yield
        finally:
            with self._lock:
                self._hooks.remove(hook)


# The session being started: copied into the adapter's task, so an adapter
# reads it at the top of ``run_session`` and a caller without a transport
# (benchmarks, tests) leaves it None.
FINISHING: ContextVar[FinishSignal | None] = ContextVar("finishing", default=None)
