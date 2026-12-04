"""One server, several (model, engine) pairs: same pair shares a loaded copy,
another pair gets its own, and each copy ages on its own clock."""

import asyncio

import pytest

from myna.core import Capabilities, SessionConfig
from myna.server import lifecycle
from myna.server.pairs import CPU, GPU, Pair
from myna.server.pool import ModelPool
from myna.testbed.adapter import Candidate


class StubAdapter:
    def __init__(self, model="base", device="cpu"):
        self.model = model
        self.device = device
        self.ran = 0
        self.unloaded = 0
        self.gate: asyncio.Event | None = None

    @property
    def candidate(self):
        return Candidate(self.model, f"stub-{self.device}", "scripted")

    def capabilities(self):
        return Capabilities(models=(self.model,), streaming=False)

    async def run_session(self, config, audio, emit):
        self.ran += 1
        if self.gate is not None:
            await self.gate.wait()

    async def unload(self):
        self.unloaded += 1


async def _noop(event):
    pass


async def _audio():
    for _ in ():
        yield


def both():
    cpu, gpu = StubAdapter(device="cpu"), StubAdapter(device="gpu")
    pool = ModelPool([(cpu, CPU, None), (gpu, GPU, None)], default=GPU)
    return pool, cpu, gpu


async def run(service):
    await service.run_session(SessionConfig(), _audio(), _noop)


def test_one_pair_advertises_the_adapters_own_models():
    adapter = StubAdapter()
    pool = ModelPool([(adapter, CPU, None)], default=CPU)

    assert pool.capabilities() == adapter.capabilities()
    assert pool.candidate == adapter.candidate


def test_several_pairs_list_the_default_first():
    pool, _, _ = both()

    assert pool.capabilities().models == ("base@gpu", "base@cpu")
    assert pool.candidate.engine == "stub-gpu"


@pytest.mark.parametrize(
    ("asked", "pair"),
    [
        (None, Pair("base", GPU)),
        ("base", Pair("base", GPU)),
        ("base@gpu", Pair("base", GPU)),
        ("base@cpu", Pair("base", CPU)),
    ],
)
def test_routes_a_request_to_its_pair(asked, pair):
    pool, cpu, gpu = both()

    service = pool.route(asked)

    assert service is not None
    assert service.pair == pair


@pytest.mark.parametrize("asked", ["other", "other@gpu", "base@tpu"])
def test_an_unserved_pair_routes_nowhere(asked):
    pool, _, _ = both()

    assert pool.route(asked) is None


def test_a_machine_without_a_gpu_refuses_the_gpu_pair():
    pool = ModelPool([(StubAdapter(), CPU, None)], default=CPU)

    assert pool.route("base@gpu") is None
    assert pool.route("base") is not None
    assert pool.route("base@cpu") is not None


async def test_the_same_pair_shares_one_copy():
    pool, cpu, gpu = both()

    await run(pool.route("base@cpu"))
    await run(pool.route("base@cpu"))

    assert cpu.ran == 2
    assert gpu.ran == 0
    assert len(pool.lifecycles) == 2


async def test_another_pair_runs_on_its_own_adapter_at_the_same_time():
    pool, cpu, gpu = both()
    cpu.gate, gpu.gate = asyncio.Event(), asyncio.Event()

    first = asyncio.ensure_future(run(pool.route("base@cpu")))
    second = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)
    await asyncio.sleep(0)

    assert (cpu.ran, gpu.ran) == (1, 1)
    cpu.gate.set()
    gpu.gate.set()
    await asyncio.gather(first, second)


async def test_a_session_with_no_model_runs_on_the_default_pair():
    pool, cpu, gpu = both()

    await run(pool)

    assert (cpu.ran, gpu.ran) == (0, 1)


async def test_each_pair_ages_on_its_own_clock(monkeypatch):
    now = [1000.0]
    monkeypatch.setattr(lifecycle.time, "monotonic", lambda: now[0])
    pool, cpu, gpu = both()
    stop = asyncio.Event()

    await run(pool.route("base@cpu"))
    await run(pool.route("base@gpu"))
    now[0] += 100
    await run(pool.route("base@gpu"))
    now[0] += 50

    for life in pool.lifecycles:
        if life.idle_seconds() >= 100:
            await life.maybe_release("unload", stop)

    assert (cpu.unloaded, gpu.unloaded) == (1, 0)


async def test_the_pool_is_busy_while_any_pair_is(monkeypatch):
    pool, cpu, gpu = both()
    gpu.gate = asyncio.Event()

    task = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)

    assert pool.busy
    gpu.gate.set()
    await task
    assert not pool.busy


async def test_exit_waits_for_every_pair():
    pool, cpu, gpu = both()
    gpu.gate = asyncio.Event()
    stop = asyncio.Event()
    task = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)

    await pool.maybe_release("exit", stop)
    assert not stop.is_set()

    gpu.gate.set()
    await task
    await pool.maybe_release("exit", stop)
    assert stop.is_set()


async def test_unload_through_the_pool_drops_every_copy():
    pool, cpu, gpu = both()
    await run(pool.route("base@cpu"))
    await run(pool.route("base@gpu"))

    await pool.maybe_release("unload", asyncio.Event())

    assert (cpu.unloaded, gpu.unloaded) == (1, 1)
