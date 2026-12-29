"""One server, several (model, engine) pairs: same pair shares a loaded copy,
another pair gets its own, and each copy ages on its own clock."""

import asyncio

import pytest

from myna.core import Capabilities, SessionConfig, TranscriptionError
from myna.server import lifecycle
from myna.server.lifecycle import MemoryCost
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


def test_the_pool_says_which_build_serves():
    # The version of the running server, which a refreshed snap that has
    # not restarted yet does not share with what snapd lists.
    one = ModelPool([(StubAdapter(), CPU, None)], default=CPU, version="0.3.4")
    two = ModelPool(
        [(StubAdapter(device="cpu"), CPU, None), (StubAdapter(device="gpu"), GPU, None)],
        default=GPU,
        version="0.3.4",
    )

    assert one.capabilities().version == "0.3.4"
    assert two.capabilities().version == "0.3.4"
    assert ModelPool([(StubAdapter(), CPU, None)], default=CPU).capabilities().version is None


def test_a_passed_over_npu_is_said_beside_the_runtime():
    pool = ModelPool([(StubAdapter(), CPU, None)], default=CPU, npu_refused="it is off")
    plain = ModelPool([(StubAdapter(), CPU, None)], default=CPU)
    assert pool.capabilities().runtime["npu_refused"] == "it is off"
    assert "npu_refused" not in (plain.capabilities().runtime or {})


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
    pool, _cpu, _gpu = both()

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
    now[0] += 400
    await run(pool.route("base@gpu"))
    now[0] += 50

    for life in pool.lifecycles:
        if life.idle_seconds() >= 100:
            await life.maybe_release("unload", stop)

    assert (cpu.unloaded, gpu.unloaded) == (1, 0)


async def test_the_pool_is_busy_while_any_pair_is(monkeypatch):
    pool, _cpu, gpu = both()
    gpu.gate = asyncio.Event()

    task = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)

    assert pool.busy
    gpu.gate.set()
    await task
    assert not pool.busy


async def test_exit_waits_for_every_pair():
    pool, _cpu, gpu = both()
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


# --- Memory: say so and do not start, never swap to another pair -------------

GB = 1024**3


class Host:
    """Free memory the pool sees; an adapter's unload hands its cost back."""

    def __init__(self, ram, vram):
        self.ram, self.vram = ram, vram

    def free_ram(self):
        return self.ram

    def free_vram(self):
        return self.vram


class Freeing(StubAdapter):
    def __init__(self, host, cost, **kwargs):
        super().__init__(**kwargs)
        self.host, self.cost = host, cost

    async def run_session(self, config, audio, emit):
        await super().run_session(config, audio, emit)
        self.host.ram -= self.cost.ram
        self.host.vram -= self.cost.vram

    async def unload(self):
        await super().unload()
        self.host.ram += self.cost.ram
        self.host.vram += self.cost.vram


CPU_COST = MemoryCost(ram=int(1.5 * GB))
GPU_COST = MemoryCost(ram=int(1.1 * GB), vram=int(3.5 * GB))


def sized(ram, vram):
    host = Host(ram, vram)
    cpu = Freeing(host, CPU_COST, device="cpu")
    gpu = Freeing(host, GPU_COST, device="gpu")
    pool = ModelPool([(cpu, CPU, CPU_COST), (gpu, GPU, GPU_COST)], default=CPU, memory=host)
    return pool, cpu, gpu, host


class Sink:
    def __init__(self):
        self.events = []

    async def __call__(self, event):
        self.events.append(event)


async def run_into(service, sink):
    await service.run_session(SessionConfig(), _audio(), sink)


async def test_a_pair_that_fits_loads_and_nothing_unloads():
    pool, cpu, gpu, _ = sized(ram=8 * GB, vram=8 * GB)
    sink = Sink()

    await run_into(pool.route("base@cpu"), sink)
    await run_into(pool.route("base@gpu"), sink)

    assert (cpu.ran, gpu.ran) == (1, 1)
    assert (cpu.unloaded, gpu.unloaded) == (0, 0)
    assert sink.events == []


async def test_an_idle_pair_unloads_to_make_room():
    pool, cpu, gpu, _host = sized(ram=int(2.5 * GB), vram=8 * GB)
    sink = Sink()
    await run_into(pool.route("base@cpu"), sink)  # leaves 1.0 GB RAM

    await run_into(pool.route("base@gpu"), sink)  # needs 1.1 GB

    assert cpu.unloaded == 1
    assert gpu.ran == 1
    assert sink.events == []


async def test_a_pair_that_cannot_fit_is_refused_not_swapped():
    pool, cpu, gpu, _host = sized(ram=8 * GB, vram=2 * GB)
    cpu.gate = asyncio.Event()
    pool.route("base@cpu").life.mark_loaded()
    busy = asyncio.ensure_future(run(pool.route("base@cpu")))
    await asyncio.sleep(0)
    sink = Sink()

    await run_into(pool.route("base@gpu"), sink)

    assert gpu.ran == 0
    assert (cpu.unloaded, gpu.unloaded) == (0, 0)
    (error,) = sink.events
    assert isinstance(error, TranscriptionError)
    assert error.code == "out_of_memory"
    assert "base@gpu" in error.message
    assert "3.5 GB of video memory" in error.message
    assert error.message.endswith("Close other applications, or choose a smaller model.")
    cpu.gate.set()
    await busy


async def test_video_memory_no_idle_pair_holds_is_still_refused():
    pool, cpu, gpu, _host = sized(ram=8 * GB, vram=2 * GB)
    sink = Sink()
    await run_into(pool.route("base@cpu"), sink)

    await run_into(pool.route("base@gpu"), sink)

    assert cpu.unloaded == 1  # it was idle, so it was tried first
    assert gpu.ran == 0
    assert [e.code for e in sink.events] == ["out_of_memory"]


async def test_a_loaded_pair_is_not_asked_again():
    pool, cpu, _gpu, host = sized(ram=8 * GB, vram=8 * GB)
    await run(pool.route("base@cpu"))
    host.ram = 0  # the copy is already paid for

    sink = Sink()
    await run_into(pool.route("base@cpu"), sink)

    assert cpu.ran == 2
    assert sink.events == []


async def test_a_pool_of_one_pair_never_refuses():
    host = Host(0, 0)
    adapter = StubAdapter()
    pool = ModelPool([(adapter, CPU, CPU_COST)], default=CPU, memory=host)

    await run(pool.route("base"))

    assert adapter.ran == 1


async def test_two_loads_do_not_race_for_the_same_memory():
    pool, _cpu, gpu, host = sized(ram=8 * GB, vram=8 * GB)
    release = asyncio.Event()

    class Slow(Freeing):
        async def run_session(self, config, audio, emit):
            await release.wait()
            await emit("loaded")
            await super().run_session(config, audio, emit)

    slow = Slow(host, CPU_COST, device="cpu")
    pool = ModelPool([(slow, CPU, CPU_COST), (gpu, GPU, GPU_COST)], default=CPU, memory=host)
    first = asyncio.ensure_future(run_into(pool.route("base@cpu"), Sink()))
    second = asyncio.ensure_future(run(pool.route("base@gpu")))
    for _ in range(5):
        await asyncio.sleep(0)

    assert gpu.ran == 0  # waits until the first copy has taken its memory
    release.set()
    await asyncio.gather(first, second)
    assert gpu.ran == 1


async def test_each_pair_gets_its_own_idle_monitor():
    pool, cpu, gpu = both()
    gpu.gate = asyncio.Event()
    stop = asyncio.Event()
    await run(pool.route("base@cpu"))
    busy = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)

    monitors = pool.watch_idle(0.1, "unload", stop)
    await asyncio.sleep(0.8)
    stop.set()
    gpu.gate.set()
    await asyncio.gather(busy, *monitors)

    assert len(monitors) == 2
    assert (cpu.unloaded, gpu.unloaded) == (1, 0)


async def test_exit_watches_the_pool_as_one():
    pool, _cpu, _gpu = both()
    stop = asyncio.Event()
    await run(pool.route("base@cpu"))

    monitors = pool.watch_idle(0.1, "exit", stop)
    await asyncio.wait_for(stop.wait(), timeout=3)
    await asyncio.gather(*monitors)

    assert len(monitors) == 1


# --- What Settings reads before a person picks a copy -------------------------


def test_several_pairs_report_their_cost_and_what_is_free():
    host = Host(ram=2 * GB, vram=6 * GB)
    pool = ModelPool(
        [(StubAdapter(device="cpu"), CPU, CPU_COST), (StubAdapter(device="gpu"), GPU, GPU_COST)],
        default=GPU,
        memory=host,
    )

    caps = pool.capabilities()

    assert caps.memory == {
        "base@gpu": {"ram": GPU_COST.ram, "vram": GPU_COST.vram, "loaded": False},
        "base@cpu": {"ram": CPU_COST.ram, "vram": 0, "loaded": False},
    }
    assert caps.memory_free == {"ram": 2 * GB, "vram": 6 * GB}


async def test_a_loaded_pair_says_so():
    pool, _cpu, _gpu, _host = sized(ram=8 * GB, vram=8 * GB)
    await run(pool.route("base@cpu"))

    memory = pool.capabilities().memory
    assert memory["base@cpu"]["loaded"] is True
    assert memory["base@gpu"]["loaded"] is False


def test_what_the_host_cannot_say_is_left_out():
    pool = ModelPool(
        [(StubAdapter(device="cpu"), CPU, CPU_COST), (StubAdapter(device="gpu"), GPU, None)],
        default=CPU,
        memory=Host(None, None),
    )

    caps = pool.capabilities()

    assert caps.memory == {"base@cpu": {"ram": CPU_COST.ram, "vram": 0, "loaded": False}}
    assert caps.memory_free == {}


def test_one_pair_reports_no_memory_as_before():
    adapter = StubAdapter()
    pool = ModelPool([(adapter, CPU, CPU_COST)], default=CPU, memory=Host(GB, GB))

    assert pool.capabilities() == adapter.capabilities()


class Echo(StubAdapter):
    """Says one event and keeps what it was given."""

    async def run_session(self, config, audio, emit):
        self.seen = (config, audio)
        await emit("heard")


@pytest.mark.parametrize("lone", [True, False])
async def test_a_session_reaches_its_adapter_whole_and_its_events_the_client(lone):
    echo = Echo(device="gpu")
    if lone:
        pool = ModelPool([(echo, GPU, None)], default=GPU)
    else:
        pool = ModelPool(
            [(Echo(device="cpu"), CPU, GPU_COST), (echo, GPU, GPU_COST)],
            default=GPU,
            memory=Host(8 * GB, 8 * GB),
        )
    config, audio, sink = SessionConfig(), _audio(), Sink()

    await pool.route("base@gpu").run_session(config, audio, sink)
    assert echo.seen[0] is config
    assert echo.seen[1] is audio
    assert sink.events == ["heard"]

    sink2 = Sink()
    again = SessionConfig()
    await pool.run_session(again, audio, sink2)
    assert sink2.events == ["heard"]
    assert echo.seen[0] is again


async def test_the_copy_idle_the_longest_is_the_one_unloaded():
    host = Host(int(3.2 * GB), 0)
    adapters = {name: Freeing(host, CPU_COST, model=name, device="cpu") for name in ("a", "b", "c")}
    pool = ModelPool(
        [(adapter, CPU, CPU_COST) for adapter in adapters.values()],
        default=CPU,
        memory=host,
    )
    sink = Sink()
    await run_into(pool.route("b@cpu"), sink)
    await asyncio.sleep(0.05)
    await run_into(pool.route("a@cpu"), sink)

    await run_into(pool.route("c@cpu"), sink)

    assert (adapters["a"].unloaded, adapters["b"].unloaded) == (0, 1)
    assert adapters["c"].ran == 1
    assert sink.events == []


class FreeRam:
    """A memory probe that reads what a test says is free, in MB."""

    def __init__(self, mb):
        self.mb = mb

    def free_ram(self):
        return self.mb * 2**20

    def free_vram(self):
        return None


async def test_idle_copies_unload_only_while_memory_is_under_the_floor(monkeypatch):
    now = [1000.0]
    monkeypatch.setattr(lifecycle.time, "monotonic", lambda: now[0])
    cpu, gpu = StubAdapter(device="cpu"), StubAdapter(device="gpu")
    memory = FreeRam(4096)
    pool = ModelPool([(cpu, CPU, None), (gpu, GPU, None)], default=GPU, memory=memory)
    await run(pool.route("base@cpu"))
    now[0] += 400
    await run(pool.route("base@gpu"))
    now[0] += 400

    await pool.relieve(1024 * 2**20)
    assert (cpu.unloaded, gpu.unloaded) == (0, 0), "plenty free: nothing is released on a timer"

    memory.mb = 512
    await pool.relieve(1024 * 2**20)
    assert (cpu.unloaded, gpu.unloaded) == (1, 1), "short: the idle ones go, longest idle first"


async def test_a_copy_in_use_is_never_unloaded_for_memory():
    cpu, gpu = StubAdapter(device="cpu"), StubAdapter(device="gpu")
    gpu.gate = asyncio.Event()
    pool = ModelPool([(cpu, CPU, None), (gpu, GPU, None)], default=GPU, memory=FreeRam(100))
    task = asyncio.ensure_future(run(pool.route("base@gpu")))
    await asyncio.sleep(0)

    await pool.relieve(1024 * 2**20)

    assert gpu.unloaded == 0
    gpu.gate.set()
    await task


async def test_a_copy_used_a_moment_ago_is_not_unloaded_for_memory(monkeypatch):
    now = [1000.0]
    monkeypatch.setattr(lifecycle.time, "monotonic", lambda: now[0])
    gpu = StubAdapter(device="gpu")
    pool = ModelPool([(gpu, GPU, None)], default=GPU, memory=FreeRam(100))
    await run(pool.route("base@gpu"))
    now[0] += 1

    await pool.relieve(1024 * 2**20)
    assert gpu.unloaded == 0

    now[0] += 400
    await pool.relieve(1024 * 2**20)
    assert gpu.unloaded == 1
