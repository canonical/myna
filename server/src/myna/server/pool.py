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

import dataclasses
import logging
from collections.abc import AsyncIterator, Sequence
from typing import TYPE_CHECKING

from myna.core import Capabilities, EventSink, PcmChunk, SessionConfig
from myna.server.lifecycle import LifecycleService
from myna.server.pairs import Pair, parse_pair

if TYPE_CHECKING:
    import asyncio

    from myna.testbed.adapter import Adapter, Candidate


class PooledPair:
    """The service for one pair: what ``ModelPool.route`` hands the transport."""

    def __init__(self, pool: ModelPool, pair: Pair, life: LifecycleService) -> None:
        self._pool = pool
        self.pair = pair
        self.life = life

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
        await self.life.run_session(config, audio, emit)


class ModelPool:
    def __init__(
        self,
        entries: Sequence[tuple[Adapter, str, None]],
        *,
        default: str,
    ) -> None:
        self._entries: dict[Pair, PooledPair] = {}
        for adapter, engine, _cost in entries:
            model = adapter.capabilities().models[0]
            pair = Pair(model, engine)
            self._entries[pair] = PooledPair(self, pair, LifecycleService(adapter))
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
        if len(self._entries) == 1:
            return caps
        pairs = [self._default, *(p for p in self._entries if p != self._default)]
        return dataclasses.replace(caps, models=tuple(str(p) for p in pairs))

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
