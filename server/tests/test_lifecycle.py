"""Idle-unload / socket-activation lifecycle (T27/T28), plus runtime
memory-pressure detection (T10). No model or sockets."""

import asyncio
import os
import platform
import socket
from pathlib import Path
from unittest import mock

import pytest
from _silence import SilenceSource

from myna.core import SessionConfig, WsUnixClient, serve_unix, systemd_socket
from myna.server import lifecycle, snap_adapter
from myna.server.lifecycle import (
    MAJOR_PAGE_FAULT_THRESHOLD,
    PSI_SOME_AVG10_THRESHOLD,
    HostMemory,
    LifecycleService,
    MemoryCost,
    MemoryPressureMonitor,
    idle_monitor,
    sample_majflt,
    shortfall,
)
from myna.testbed import FakeAdapter, Harness
from myna.testbed.adapter import Candidate


class StubService:
    def __init__(self):
        self.unloaded = 0
        self.ran = 0

    @property
    def candidate(self):
        return Candidate("m", "e", "s")

    async def run_session(self, config, audio, emit):
        self.ran += 1
        async for _ in audio:
            pass

    async def unload(self):
        self.unloaded += 1


async def _empty_audio():
    for _ in ():
        yield


async def _noop_emit(event):
    pass


async def _run_one(life):
    await life.run_session(SessionConfig(), _empty_audio(), _noop_emit)


async def test_run_session_delegates_and_tracks_idle():
    stub = StubService()
    life = LifecycleService(stub)
    assert not life.busy
    await _run_one(life)
    assert stub.ran == 1
    assert not life.busy
    assert life.idle_seconds() >= 0.0


async def test_unload_action_releases_once_then_rearms():
    stub = StubService()
    life = LifecycleService(stub)
    stop = asyncio.Event()

    await life.maybe_release("unload", stop)
    await life.maybe_release("unload", stop)  # idempotent within one idle period
    assert stub.unloaded == 1
    assert not stop.is_set()

    await _run_one(life)  # a fresh session re-arms
    await life.maybe_release("unload", stop)
    assert stub.unloaded == 2


async def test_unload_trims_the_heap_after_the_adapter_releases():
    """Freed weights sit in glibc's arenas until trimmed, so the trim must
    happen, and only once the adapter has actually dropped them."""
    stub = StubService()
    life = LifecycleService(stub)
    seen = []

    def record_trim():
        seen.append(stub.unloaded)

    with mock.patch.object(lifecycle, "_malloc_trim", record_trim):
        await life.unload()
    assert seen == [1]


async def test_a_long_session_trims_the_heap_while_it_runs():
    """A press can outlast every unload: the freed scratch of a 14 minute
    streaming dictation was 410 MB that only a trim returned."""

    class LongService(StubService):
        async def run_session(self, config, audio, emit):
            await asyncio.sleep(0.2)

    life = LifecycleService(LongService())
    seen = []

    def record_trim():
        seen.append(life.busy)

    with (
        mock.patch.object(lifecycle, "TRIM_INTERVAL_S", 0.05),
        mock.patch.object(lifecycle, "TRIM_SETTLE_S", 0.0),
        mock.patch.object(lifecycle, "_malloc_trim", record_trim),
    ):
        await _run_one(life)
        await life._trim_task
        count = len(seen)
        await asyncio.sleep(0.15)
    assert seen.count(True) >= 2
    assert len(seen) == count, "the trimming stops with the session"


async def test_a_finished_session_trims_the_heap_once_idle():
    """A short dictation never reaches the periodic trim: whisper's 400 MB
    of freed decode scratch stayed in the arenas for hours (intel soak, 7.5 h,
    1.80 to 2.22 GB), while a trim between sessions took it back to 1.0 GB."""
    life = LifecycleService(StubService())
    seen = []

    def record_trim():
        seen.append(life.busy)

    with (
        mock.patch.object(lifecycle, "TRIM_SETTLE_S", 0.01),
        mock.patch.object(lifecycle, "_malloc_trim", record_trim),
    ):
        await _run_one(life)
        await life._trim_task
    assert seen == [False]


async def test_a_press_right_after_a_session_skips_the_trim():
    life = LifecycleService(StubService())
    seen = []

    def record_trim():
        seen.append(1)

    with (
        mock.patch.object(lifecycle, "TRIM_SETTLE_S", 0.2),
        mock.patch.object(lifecycle, "_malloc_trim", record_trim),
    ):
        await _run_one(life)
        await _run_one(life)
        await asyncio.sleep(0.05)
        assert seen == []
        await life._trim_task
    assert seen == [1], "only the last session's trim runs"


async def test_a_session_never_starts_while_a_trim_runs():
    import threading
    import time as _time

    trimming = threading.Event()
    log = []

    def slow_trim():
        trimming.set()
        _time.sleep(0.2)
        log.append("trim done")

    class Probe(StubService):
        async def run_session(self, config, audio, emit):
            log.append("session")

    life = LifecycleService(Probe())
    with (
        mock.patch.object(lifecycle, "TRIM_SETTLE_S", 0.0),
        mock.patch.object(lifecycle, "_malloc_trim", slow_trim),
    ):
        await _run_one(life)
        while not trimming.is_set():
            await asyncio.sleep(0.005)
        await _run_one(life)
        await life._trim_task
    assert log[:3] == ["session", "trim done", "session"]


@pytest.mark.skipif(platform.libc_ver()[0] != "glibc", reason="malloc_trim is glibc-only")
async def test_malloc_trim_runs_on_glibc():
    """Guards the ctypes lookup: a rename or a bad symbol would fall into the
    'not glibc' branch and silently stop returning memory."""
    assert lifecycle._malloc_trim() is True


async def test_exit_action_sets_stop_does_not_unload():
    stub = StubService()
    life = LifecycleService(stub)
    stop = asyncio.Event()
    await life.maybe_release("exit", stop)
    assert stop.is_set()
    assert stub.unloaded == 0


async def test_busy_session_blocks_release():
    gate = asyncio.Event()

    class Blocking(StubService):
        async def run_session(self, config, audio, emit):
            await gate.wait()

    life = LifecycleService(Blocking())
    stop = asyncio.Event()
    task = asyncio.ensure_future(_run_one(life))
    await asyncio.sleep(0)  # let the session start
    assert life.busy
    await life.maybe_release("unload", stop)
    assert not stop.is_set()  # nothing released while a session is in flight
    gate.set()
    await task
    assert not life.busy


async def test_idle_monitor_releases_after_timeout():
    stub = StubService()
    life = LifecycleService(stub)
    stop = asyncio.Event()
    monitor = asyncio.ensure_future(idle_monitor(life, 0.05, "unload", stop))
    await asyncio.sleep(0.7)  # > the 0.5s minimum check tick
    assert stub.unloaded >= 1
    stop.set()
    await monitor


def test_systemd_socket_none_without_activation(monkeypatch):
    monkeypatch.delenv("LISTEN_PID", raising=False)
    monkeypatch.delenv("LISTEN_FDS", raising=False)
    assert systemd_socket() is None


def test_systemd_socket_none_for_other_pid(monkeypatch):
    monkeypatch.setenv("LISTEN_PID", "999999")  # not us
    monkeypatch.setenv("LISTEN_FDS", "1")
    assert systemd_socket() is None


def test_a_root_socket_gets_a_parent_user_clients_can_reach(tmp_path, monkeypatch):
    from myna.core import transport_ws

    monkeypatch.setattr(transport_ws.os, "geteuid", lambda: 0)
    previous = os.umask(0o077)
    path = tmp_path / "provider" / "svc.sock"
    try:
        sock = transport_ws._bind_atomic_unix(path)
    finally:
        os.umask(previous)
    try:
        assert (path.parent.stat().st_mode & 0o777) == 0o755
        assert (path.stat().st_mode & 0o777) == 0o666
    finally:
        sock.close()


async def test_a_socket_handed_in_by_systemd_outlives_the_server(tmp_path):
    path = tmp_path / "svc.sock"
    inherited = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    inherited.bind(str(path))
    inherited.listen()
    async with serve_unix(FakeAdapter(), path, sock=inherited):
        pass
    assert path.exists()  # systemd keeps listening on it for the next start
    inherited.close()


async def test_serve_unix_stages_0700_dir_0600_socket_and_cleans_up(tmp_path):
    path = tmp_path / "nested" / "svc.sock"
    async with serve_unix(FakeAdapter(), path):
        assert (path.parent.stat().st_mode & 0o777) == 0o700
        assert (path.stat().st_mode & 0o777) == 0o600
        assert not Path(f"{path}.tmp").exists()
        record = await Harness().run(
            client=WsUnixClient(path),
            candidate=FakeAdapter().candidate,
            source=SilenceSource(0.3),
        )
    assert record.events[-1].event.type == "transcription.done"
    assert not path.exists()


async def test_serves_on_a_pre_bound_socket(tmp_path):
    # the T28 mechanism: systemd hands us a bound+listening socket; we serve
    # on it instead of binding a path.
    path = tmp_path / "a.sock"
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.bind(str(path))
    sock.listen()
    async with serve_unix(FakeAdapter(), sock=sock):
        record = await Harness().run(
            client=WsUnixClient(path),
            candidate=FakeAdapter().candidate,
            source=SilenceSource(0.3),
        )
    assert record.events[-1].event.type == "transcription.done"


# --- T10: runtime memory-pressure detection --------------------------------


def test_sample_majflt_is_a_nonnegative_int():
    # Smoke test on the real process; the delta (not the absolute value) is
    # the signal everywhere else, but the primitive itself must not explode.
    assert sample_majflt() >= 0


def test_monitor_healthy_machine_stays_silent(monkeypatch):
    """No cgroup limit, no PSI signal, majflt delta well under threshold:
    the acceptance criterion's 'lifted' half -- no false positive."""
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: None)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: 0.0)
    monitor = MemoryPressureMonitor()
    monitor.begin_session()
    assert monitor.observe_decode(0, 5) is None


def test_monitor_undersized_cgroup_warns_on_first_decode_even_with_no_faults(monkeypatch):
    """Reproduces the 2026-08-28 discovery deterministically: a cgroup limit
    below what the model needs is known at model-load time, before a single
    decode has faulted -- this is the 'memory.high = 800 MB' half of the
    acceptance criterion, made safe to test without inducing real thrash."""
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: 800 * 1024**2)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: 0.0)
    monitor = MemoryPressureMonitor()
    monitor.begin_session()
    warning = monitor.observe_decode(0, 0)  # zero faults -- cgroup fact alone is enough
    assert warning == lifecycle.MEMORY_PRESSURE_MESSAGE
    assert "page fault" not in warning.lower()  # SPEC: never say "page faults" to a user


def test_monitor_majflt_delta_over_threshold_warns(monkeypatch):
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: None)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: None)
    monitor = MemoryPressureMonitor()
    monitor.begin_session()
    assert monitor.observe_decode(0, MAJOR_PAGE_FAULT_THRESHOLD) is None  # exactly at, not over
    assert monitor.observe_decode(0, MAJOR_PAGE_FAULT_THRESHOLD + 1) is not None


def test_monitor_psi_over_threshold_warns_even_with_no_faults(monkeypatch):
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: None)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: PSI_SOME_AVG10_THRESHOLD + 1.0)
    monitor = MemoryPressureMonitor()
    monitor.begin_session()
    assert monitor.observe_decode(0, 0) is not None


def test_monitor_debounces_within_a_session_then_rearms_on_the_next(monkeypatch):
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: 800 * 1024**2)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: 0.0)
    monitor = MemoryPressureMonitor()

    monitor.begin_session()
    assert monitor.observe_decode(0, 0) is not None  # first decode of session 1: warns
    assert monitor.observe_decode(0, 0) is None  # second decode, same session: debounced
    assert monitor.observe_decode(0, 999999) is None  # even a huge delta: still debounced

    monitor.begin_session()  # a fresh session re-arms (mirrors LifecycleService)
    assert monitor.observe_decode(0, 0) is not None


def test_monitor_healthy_cgroup_does_not_mask_a_real_page_fault_storm(monkeypatch):
    """A generously-sized cgroup must not suppress the behavioural signal --
    the cgroup check is one *additional* way to trigger, not a gate on the
    others."""
    monkeypatch.setattr(lifecycle, "_cgroup_memory_limit_bytes", lambda: 8 * 1024**3)
    monkeypatch.setattr(lifecycle, "_read_psi_some_avg10", lambda: None)
    monitor = MemoryPressureMonitor()
    monitor.begin_session()
    assert monitor.observe_decode(0, MAJOR_PAGE_FAULT_THRESHOLD + 1) is not None


def test_read_psi_degrades_to_none_when_file_is_absent():
    assert lifecycle._read_psi_some_avg10("/nonexistent/path/for/sure") is None


def test_read_psi_degrades_to_none_on_malformed_content(tmp_path):
    bogus = tmp_path / "memory"
    bogus.write_text("garbage\nnot the psi format at all\n")
    assert lifecycle._read_psi_some_avg10(str(bogus)) is None


def test_read_psi_parses_the_real_kernel_format(tmp_path):
    psi = tmp_path / "memory"
    psi.write_text(
        "some avg10=12.34 avg60=5.00 avg300=1.00 total=999\n"
        "full avg10=1.00 avg60=0.50 avg300=0.10 total=111\n"
    )
    assert lifecycle._read_psi_some_avg10(str(psi)) == 12.34


def test_cgroup_memory_limit_degrades_to_none_when_unreadable(monkeypatch):
    """Snap confinement, cgroup v1, or no cgroup at all -- must not raise."""

    def _raise(self, *a, **kw):
        raise OSError("confined")

    monkeypatch.setattr(Path, "read_text", _raise)
    assert lifecycle._cgroup_memory_limit_bytes() is None


def test_cgroup_memory_limit_walks_ancestors_and_takes_the_minimum(tmp_path, monkeypatch):
    """The limit that bit the 2026-08-28 baseline was on the process's own
    scope, but a limit on any ancestor slice has the same effect -- mirrors
    myna.benchmarker.guard's identical-purpose walk (T02)."""
    (tmp_path / "proc_self_cgroup").write_text("0::/leaf/child\n")
    cgroup_root = tmp_path / "sys_fs_cgroup"
    leaf, child = cgroup_root / "leaf", cgroup_root / "leaf" / "child"
    child.mkdir(parents=True)
    (leaf / "memory.high").write_text("max\n")
    (leaf / "memory.max").write_text(f"{3 * 1024**3}\n")
    (child / "memory.high").write_text(f"{1024**3}\n")  # smallest: the answer
    (child / "memory.max").write_text("max\n")

    real_path = Path

    def fake_path(p, *args, **kwargs):
        if p == "/proc/self/cgroup":
            return real_path(tmp_path / "proc_self_cgroup")
        if p == "/sys/fs/cgroup":
            return real_path(cgroup_root)
        return real_path(p, *args, **kwargs)

    monkeypatch.setattr(lifecycle, "Path", fake_path)
    monkeypatch.delenv(snap_adapter.SNAP_ENV, raising=False)
    assert lifecycle._cgroup_memory_limit_bytes() == 1024**3


def test_cgroup_memory_limit_reads_only_its_own_scope_under_a_snap(tmp_path, monkeypatch):
    """snapd's template grants a service its own memory.{high,max} and no
    parent slice's, so reading those logs an AppArmor denial on every model
    load and can never succeed."""
    (tmp_path / "proc_self_cgroup").write_text("0::/leaf/child\n")
    cgroup_root = tmp_path / "sys_fs_cgroup"
    leaf, child = cgroup_root / "leaf", cgroup_root / "leaf" / "child"
    child.mkdir(parents=True)
    (leaf / "memory.max").write_text(f"{1024**3}\n")
    (child / "memory.max").write_text(f"{3 * 1024**3}\n")
    opened: list[Path] = []
    real_path, real_read_text = Path, Path.read_text

    def fake_path(p, *args, **kwargs):
        if p == "/proc/self/cgroup":
            return real_path(tmp_path / "proc_self_cgroup")
        if p == "/sys/fs/cgroup":
            return real_path(cgroup_root)
        return real_path(p, *args, **kwargs)

    def recording_read_text(self, *args, **kwargs):
        opened.append(self)
        return real_read_text(self, *args, **kwargs)

    monkeypatch.setattr(lifecycle, "Path", fake_path)
    monkeypatch.setattr(Path, "read_text", recording_read_text)
    monkeypatch.setenv(snap_adapter.SNAP_ENV, f"{snap_adapter.MOUNT_ROOT}/myna-parakeet/x1")
    assert lifecycle._cgroup_memory_limit_bytes() == 3 * 1024**3
    assert not [p for p in opened if p.parent == leaf]


def test_cgroup_memory_limit_none_when_nothing_is_limited(tmp_path, monkeypatch):
    (tmp_path / "proc_self_cgroup").write_text("0::/leaf\n")
    cgroup_root = tmp_path / "sys_fs_cgroup"
    leaf = cgroup_root / "leaf"
    leaf.mkdir(parents=True)
    (leaf / "memory.high").write_text("max\n")
    (leaf / "memory.max").write_text("max\n")

    real_path = Path

    def fake_path(p, *args, **kwargs):
        if p == "/proc/self/cgroup":
            return real_path(tmp_path / "proc_self_cgroup")
        if p == "/sys/fs/cgroup":
            return real_path(cgroup_root)
        return real_path(p, *args, **kwargs)

    monkeypatch.setattr(lifecycle, "Path", fake_path)
    assert lifecycle._cgroup_memory_limit_bytes() is None


# --- Memory a pair needs, and what the host has ------------------------------


async def test_a_copy_is_loaded_from_its_first_session_until_unloaded():
    life = LifecycleService(StubService())
    assert not life.loaded

    await _run_one(life)
    assert life.loaded

    await life.unload()
    assert life.loaded is False

    life.mark_loaded()
    assert life.loaded


def test_host_memory_reads_available_ram(tmp_path):
    meminfo = tmp_path / "meminfo"
    meminfo.write_text("MemTotal:  16000000 kB\nMemFree:  100 kB\nMemAvailable:  2048 kB\n")

    assert HostMemory(meminfo=meminfo).free_ram() == 2048 * 1024


def test_host_memory_without_meminfo_is_unknown(tmp_path):
    assert HostMemory(meminfo=tmp_path / "missing").free_ram() is None


def test_host_memory_asks_the_driver_for_free_video_memory():
    class Nvml:
        def nvmlInit_v2(self):
            return 0

        def nvmlDeviceGetHandleByIndex_v2(self, index, handle):
            return 0

        def nvmlDeviceGetMemoryInfo(self, handle, info):
            info._obj.free = 7 * 1024**3
            return 0

    assert HostMemory(load_nvml=lambda: Nvml()).free_vram() == 7 * 1024**3


def test_host_memory_without_a_driver_has_no_video_memory_to_report():
    def missing():
        raise OSError("no libnvidia-ml")

    assert HostMemory(load_nvml=missing).free_vram() is None


def test_host_memory_whose_driver_refuses_is_unknown():
    class Broken:
        def nvmlInit_v2(self):
            return 9

    assert HostMemory(load_nvml=lambda: Broken()).free_vram() is None


GB = 1024**3


class Free:
    def __init__(self, ram=None, vram=None):
        self.ram, self.vram = ram, vram

    def free_ram(self):
        return self.ram

    def free_vram(self):
        return self.vram


def test_nothing_is_short_when_both_fit():
    assert shortfall(MemoryCost(ram=1 * GB, vram=3 * GB), Free(2 * GB, 4 * GB)) is None


def test_ram_that_does_not_fit_is_named_in_plain_words():
    why = shortfall(MemoryCost(ram=3 * GB, vram=0), Free(1 * GB, None))

    assert why is not None
    assert "3.0 GB of memory" in why
    assert "1.0 GB" in why
    assert "video" not in why


def test_video_memory_that_does_not_fit_is_named():
    why = shortfall(MemoryCost(ram=1 * GB, vram=3 * GB), Free(8 * GB, 2 * GB))

    assert why is not None
    assert "3.0 GB of video memory" in why
    assert "2.0 GB" in why


def test_both_short_names_both():
    why = shortfall(MemoryCost(ram=3 * GB, vram=3 * GB), Free(1 * GB, 1 * GB))

    assert why is not None
    assert "video memory" in why
    assert "3.0 GB of memory" in why


def test_what_the_host_cannot_report_is_not_held_against_the_pair():
    assert shortfall(MemoryCost(ram=99 * GB, vram=99 * GB), Free(None, None)) is None


async def test_a_service_with_nothing_to_unload_still_leaves_a_copy_unloaded():
    class Bare:
        candidate = Candidate("m", "e", "s")

    life = LifecycleService(Bare())
    life.mark_loaded()

    await life.unload()

    assert life.loaded is False


async def test_a_copy_is_never_idle_while_a_session_runs():
    started, finish = asyncio.Event(), asyncio.Event()

    class Slow(StubService):
        async def run_session(self, config, audio, emit):
            started.set()
            await finish.wait()

    life = LifecycleService(Slow())
    session = asyncio.create_task(_run_one(life))
    await started.wait()
    await asyncio.sleep(0.01)

    assert life.idle_seconds() == 0.0

    finish.set()
    await session
    assert life.idle_seconds() >= 0.0


def test_host_memory_reads_this_machine_by_default():
    assert HostMemory().free_ram() > 0


def test_the_first_card_is_the_one_asked_with_real_handles():
    import ctypes

    class Nvml:
        def nvmlInit_v2(self):
            return 0

        def nvmlDeviceGetHandleByIndex_v2(self, index, handle):
            assert isinstance(handle._obj, ctypes.c_void_p)
            return 0 if index == 0 else 5

        def nvmlDeviceGetMemoryInfo(self, handle, info):
            assert handle is not None
            info._obj.free = 3 * 1024**3
            return 0

    assert HostMemory(load_nvml=lambda: Nvml()).free_vram() == 3 * 1024**3


def test_a_driver_that_cannot_give_the_card_or_its_memory_is_unknown():
    class NoCard:
        def nvmlInit_v2(self):
            return 0

        def nvmlDeviceGetHandleByIndex_v2(self, index, handle):
            return 5

    class NoInfo(NoCard):
        def nvmlDeviceGetHandleByIndex_v2(self, index, handle):
            return 0

        def nvmlDeviceGetMemoryInfo(self, handle, info):
            return 5

    assert HostMemory(load_nvml=lambda: NoCard()).free_vram() is None
    assert HostMemory(load_nvml=lambda: NoInfo()).free_vram() is None


def test_exactly_what_is_free_is_not_short():
    assert shortfall(MemoryCost(ram=2 * GB, vram=4 * GB), Free(2 * GB, 4 * GB)) is None


def test_a_shortfall_reads_as_sizes_and_what_is_free():
    assert shortfall(MemoryCost(ram=3 * GB, vram=0), Free(GB, None)) == (
        "3.0 GB of memory (1.0 GB free)"
    )
    both = shortfall(MemoryCost(ram=3 * GB, vram=5 * GB), Free(GB, 2 * GB))
    assert both == ("5.0 GB of video memory (2.0 GB free) and 3.0 GB of memory (1.0 GB free)")


def test_sizes_are_read_in_binary_gigabytes():
    why = shortfall(MemoryCost(ram=int(30.5 * GB), vram=0), Free(GB, None))
    assert why == "30.5 GB of memory (1.0 GB free)"


def test_a_pair_that_needs_no_video_memory_never_asks_for_it():
    class NoCardProbe(Free):
        def free_vram(self):
            raise AssertionError("asked for video memory")

        def free_ram(self):
            return GB

    assert shortfall(MemoryCost(ram=GB, vram=0), NoCardProbe()) is None


def test_a_pair_that_needs_no_ram_never_asks_for_it():
    class NoRamProbe(Free):
        def free_ram(self):
            raise AssertionError("asked for memory")

    assert shortfall(MemoryCost(ram=0, vram=GB), NoRamProbe(vram=2 * GB)) is None
