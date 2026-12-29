"""Several (model, engine) pairs behind one server.

Each pair is one adapter with its own ``LifecycleService``, so a pair a session
named stays loaded, is shared by every session that names it, and unloads on
its own idle clock. ``route`` is how the transport turns ``transcription.model``
into the service that runs the session; a session that names nothing, and the
internal dialect, run on the default pair.

A pool of one pair advertises exactly what its adapter does, so a snap that
cannot offer a second engine looks the same as it did before pools.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import logging
from collections.abc import AsyncIterator, Sequence
from typing import TYPE_CHECKING

from myna.core import Capabilities, EventSink, PcmChunk, SessionConfig, TranscriptionError
from myna.server.lifecycle import (
    HostMemory,
    LifecycleService,
    MemoryCost,
    MemoryProbe,
    OutOfMemory,
    Releasable,
    idle_monitor,
    shortfall,
)
from myna.server.pairs import Pair, parse_pair

if TYPE_CHECKING:
    from myna.core import TranscriptionEvent
    from myna.testbed.adapter import Adapter, Candidate


# What an idle copy is spared before memory can unload it: as long as the idle
# timer it replaces, so the reload that follows is never more frequent than it was.
IDLE_GRACE_S = 300.0


class PooledPair:
    """The service for one pair: what ``ModelPool.route`` hands the transport."""

    def __init__(
        self,
        pool: ModelPool,
        pair: Pair,
        adapter: Adapter,
        cost: MemoryCost | None,
    ) -> None:
        life = LifecycleService(adapter)
        self._pool = pool
        self.pair = pair
        self.life = life
        self.cost = cost
        self.adapter = adapter

    @property
    def candidate(self) -> Candidate:
        return self.life.candidate

    @property
    def streaming(self) -> bool | None:
        return self.life.streaming

    def capabilities(self) -> Capabilities:
        return self.life.capabilities()

    async def run_session(
        self, config: SessionConfig, audio: AsyncIterator[PcmChunk], emit: EventSink
    ) -> None:
        """Run on this pair's copy. A copy that is not loaded is first checked
        against free memory: short of it, the session ends with
        ``out_of_memory`` and nothing else runs in its place."""
        if self.life.loaded or not self._pool.guards(self):
            await self.life.run_session(config, audio, emit)
            return
        async with self._pool.admission() as admitted:
            try:
                await self._pool.make_room(self)
            except OutOfMemory as exc:
                await emit(TranscriptionError(code="out_of_memory", message=str(exc)))
                return
            self.life.mark_loaded()

            async def release_on_first_event(event: TranscriptionEvent) -> None:
                admitted.release()
                await emit(event)

            await self.life.run_session(config, audio, release_on_first_event)


class _Admission:
    """The pool's admission lock, held from the memory check until the copy
    has loaded (its first event) or the session ended, so two loads never
    count the same free memory. Released at most once."""

    def __init__(self, lock: asyncio.Lock) -> None:
        self._lock = lock
        self._held = False

    async def __aenter__(self) -> _Admission:
        await self._lock.acquire()
        self._held = True
        return self

    def release(self) -> None:
        if self._held:
            self._held = False
            self._lock.release()

    async def __aexit__(self, *exc: object) -> None:
        self.release()


class ModelPool:
    def __init__(
        self,
        entries: Sequence[tuple[Adapter, str, MemoryCost | None]],
        *,
        default: str,
        memory: MemoryProbe | None = None,
        log: logging.Logger | None = None,
        version: str | None = None,
        npu_refused: str | None = None,
    ) -> None:
        self._version = version
        self._npu_refused = npu_refused
        self._memory = memory or HostMemory()
        self._log = log or logging.getLogger(__name__)
        self._lock = asyncio.Lock()
        self._entries: dict[Pair, PooledPair] = {}
        for adapter, engine, cost in entries:
            model = adapter.capabilities().models[0]
            pair = Pair(model, engine)
            self._entries[pair] = PooledPair(self, pair, adapter, cost)
        self._default = next(p for p in self._entries if p.engine == default)

    @property
    def default(self) -> PooledPair:
        return self._entries[self._default]

    @property
    def lifecycles(self) -> list[LifecycleService]:
        return [entry.life for entry in self._entries.values()]

    @property
    def candidate(self) -> Candidate:
        return self.default.candidate

    @property
    def streaming(self) -> bool | None:
        return self.default.streaming

    def capabilities(self) -> Capabilities:
        caps = self.default.capabilities()
        if self._version is not None:
            caps = dataclasses.replace(caps, version=self._version)
        if self._npu_refused is not None:
            # A configured NPU was passed over: say so where Settings looks.
            runtime = {**(caps.runtime or {}), "npu_refused": self._npu_refused}
            caps = dataclasses.replace(caps, runtime=runtime)
        if len(self._entries) == 1:
            return caps
        pairs = [self._default, *(p for p in self._entries if p != self._default)]
        memory = {
            str(p): {
                "ram": e.cost.ram,
                "vram": e.cost.vram,
                "loaded": e.life.loaded,
            }
            for p in pairs
            if (e := self._entries[p]).cost is not None
        }
        free = {"ram": self._memory.free_ram(), "vram": self._memory.free_vram()}
        return dataclasses.replace(
            caps,
            models=tuple(str(p) for p in pairs),
            memory=memory,
            memory_free={k: v for k, v in free.items() if v is not None},
        )

    def route(self, model: str | None) -> PooledPair | None:
        """The service for the pair ``model`` names, ``None`` if it is not
        served. A bare id takes the default engine; no model takes the default
        pair."""
        if model is None:
            return self.default
        asked = parse_pair(model)
        for pair, entry in self._entries.items():
            if pair.model == asked.model and pair.engine == (asked.engine or self._default.engine):
                return entry
        return None

    async def run_session(
        self, config: SessionConfig, audio: AsyncIterator[PcmChunk], emit: EventSink
    ) -> None:
        await self.default.run_session(config, audio, emit)

    def guards(self, entry: PooledPair) -> bool:
        """A lone pair has nothing to share memory with, so it is never held
        back: it behaves as a server without a pool."""
        return len(self._entries) > 1 and entry.cost is not None

    def admission(self) -> _Admission:
        return _Admission(self._lock)

    async def make_room(self, entry: PooledPair) -> None:
        """Unload idle copies, longest idle first, until ``entry`` fits.
        Raises ``OutOfMemory`` when it does not fit and nothing idle is left."""
        if entry.cost is None:
            raise AssertionError("Invariant failed: entry.cost is not None")
        while (short := shortfall(entry.cost, self._memory)) is not None:
            idle = [
                e
                for e in self._entries.values()
                if e is not entry and e.life.loaded and not e.life.busy
            ]
            if not idle:
                raise OutOfMemory(
                    f"Not enough free memory to start {entry.pair}: it needs {short}. "
                    "Close other applications, or choose a smaller model."
                )
            victim = max(idle, key=lambda e: e.life.idle_seconds())
            self._log.info("memory short for %s -> unloading idle %s", entry.pair, victim.pair)
            await victim.life.unload()

    async def relieve(self, floor: int, grace: float = IDLE_GRACE_S) -> None:
        """Unload idle copies, longest idle first, while less than ``floor``
        bytes of RAM are free (the same measure ``make_room`` uses). A copy in
        use, or idle for less than ``grace`` seconds, is never touched: one
        that just finished a session would be loaded again for the next."""
        while (short := shortfall(MemoryCost(ram=floor), self._memory)) is not None:
            idle = [
                e
                for e in self._entries.values()
                if e.life.loaded and not e.life.busy and e.life.idle_seconds() >= grace
            ]
            if not idle:
                return
            victim = max(idle, key=lambda e: e.life.idle_seconds())
            self._log.info("memory low (%s) -> unloading idle %s", short, victim.pair)
            await victim.life.unload()

    def watch_pressure(
        self, floor: int, stop: asyncio.Event, *, interval: float = 5.0
    ) -> list[asyncio.Future[None]]:
        """Keep the models loaded, and unload them only when memory runs low,
        not when a timer says they were idle."""

        async def watch() -> None:
            while not stop.is_set():
                with contextlib.suppress(asyncio.TimeoutError):
                    await asyncio.wait_for(stop.wait(), timeout=interval)
                if not stop.is_set():
                    await self.relieve(floor)

        return [asyncio.ensure_future(watch())]

    def watch_idle(
        self,
        timeout: float,
        action: str,
        stop: asyncio.Event,
        *,
        log: logging.Logger | None = None,
    ) -> list[asyncio.Future[None]]:
        """Start the idle monitors: one per copy for ``unload``, each on its
        own clock; one for the whole pool for ``exit``, which ends the process
        and so waits until no copy is in use."""
        targets: Sequence[Releasable] = [self] if action == "exit" else self.lifecycles
        return [
            asyncio.ensure_future(idle_monitor(target, timeout, action, stop, log=log))
            for target in targets
        ]

    @property
    def busy(self) -> bool:
        return any(life.busy for life in self.lifecycles)

    def idle_seconds(self) -> float:
        return min(life.idle_seconds() for life in self.lifecycles)

    async def maybe_release(
        self, action: str, stop: asyncio.Event, log: logging.Logger | None = None
    ) -> None:
        """Release the whole pool: exit once no pair is busy, or unload every
        copy. Per-copy release on each pair's own clock is its lifecycle's."""
        if self.busy:
            return
        for life in self.lifecycles:
            await life.maybe_release(action, stop, log)
