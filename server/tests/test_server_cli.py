"""Tests for the server CLI's streaming-flag validation, adapter dispatch and
provider.env sharing.

The re-decode tuning flags are whisper-only (contracts/strategy-config.md) and
misuse only warns, so the log is the whole signal - assert on it.
"""

import contextlib
import logging
from pathlib import Path

import pytest

from myna.server import snap_adapter
from myna.server.cli import (
    _validate_streaming_args,
    build_adapter,
    build_parser,
    build_pool,
    main,
)


def parse(*extra):
    return build_parser().parse_args(["--socket", "/run/myna.sock", *extra])


def test_tuning_flags_warn_when_streaming_is_off(caplog):
    with caplog.at_level(logging.WARNING):
        _validate_streaming_args(parse("--stream-cadence-s", "2"))

    assert "--stream-cadence-s" in caplog.text
    assert "ignored without --streaming" in caplog.text


def test_tuning_flags_warn_for_adapters_that_do_not_read_them(caplog):
    with caplog.at_level(logging.WARNING):
        _validate_streaming_args(
            parse("--streaming", "--adapter", "parakeet", "--stream-beam-size", "5")
        )

    assert "--stream-beam-size" in caplog.text
    assert "whisper-only" in caplog.text
    assert "parakeet" in caplog.text


def test_tuning_flags_are_silent_for_streaming_whisper(caplog):
    with caplog.at_level(logging.WARNING):
        _validate_streaming_args(parse("--streaming", "--stream-window-cap-s", "10"))

    assert caplog.text == ""


def test_no_tuning_flags_is_silent(caplog):
    with caplog.at_level(logging.WARNING):
        _validate_streaming_args(parse())

    assert caplog.text == ""


def test_fake_adapter_builds_without_any_extra():
    from myna.testbed.fake import FakeAdapter

    assert isinstance(build_adapter(parse("--adapter", "fake")), FakeAdapter)


def test_fake_adapter_streams_only_with_streaming():
    assert build_adapter(parse("--adapter", "fake")).capabilities().streaming is False
    streaming = build_adapter(parse("--adapter", "fake", "--streaming"))
    assert streaming.capabilities().streaming is True


def test_the_served_fake_takes_keywords_so_wire_clients_can_cover_them():
    assert build_adapter(parse("--adapter", "fake")).capabilities().keywords is True


async def test_the_served_fake_says_the_transcript_it_is_given():
    from myna.core import SessionConfig, TranscriptionFinal

    adapter = build_adapter(parse("--adapter", "fake", "--transcript", "Hi Sam, comma, thanks."))
    events = []

    async def emit(event):
        events.append(event)

    async def no_audio():
        for chunk in ():
            yield chunk

    await adapter.run_session(SessionConfig(), no_audio(), emit)
    finals = [e.text for e in events if isinstance(e, TranscriptionFinal)]
    assert finals == ["Hi Sam, comma, thanks."]


def test_whisper_streaming_defaults_are_the_measured_ones():
    """The re-decode cadence is a measured value, not a taste.

    Whisper's encoder costs the same per call whatever the window holds (a
    fixed 30 s of padded mel), so streaming cost is ticks x a constant and the
    cadence is the only lever on it. 2.0 was chosen over the original 1.0 on a
    302 s measurement: encoder duty cycle 45.4% -> 18.2% at unchanged WER
    Pinned here so changing the literal has to come
    with a new measurement.

    The CLI is asserted against the same constants because it used to repeat
    the literals, and a default changed in one place would silently not change
    in the other. Needs no model and no fixtures, so it lives here rather than
    beside the model-backed streaming tests, which skip without both.
    """
    import argparse

    from myna.testbed.whisper import (
        STREAM_BEAM_SIZE,
        STREAM_CADENCE_S,
        STREAM_WINDOW_CAP_S,
        FasterWhisperAdapter,
    )

    assert (STREAM_CADENCE_S, STREAM_WINDOW_CAP_S, STREAM_BEAM_SIZE) == (2.0, 30.0, 1)

    adapter = FasterWhisperAdapter("tiny", streaming=True)
    assert adapter._stream_cadence_s == STREAM_CADENCE_S
    assert adapter._stream_window_cap_s == STREAM_WINDOW_CAP_S
    assert adapter._stream_beam_size == STREAM_BEAM_SIZE

    # No streaming flags on the namespace: the CLI must fall through to the
    # adapter's constants rather than to literals of its own.
    from_cli = build_adapter(
        argparse.Namespace(
            adapter="whisper", model="tiny", device="cpu", compute_type=None, streaming=True
        )
    )
    assert from_cli._stream_cadence_s == STREAM_CADENCE_S
    assert from_cli._stream_window_cap_s == STREAM_WINDOW_CAP_S
    assert from_cli._stream_beam_size == STREAM_BEAM_SIZE


def test_whisper_decode_options_are_the_measured_ones():
    """The temperature ladder is capped at two steps, on both paths.

    faster-whisper's default is six: a segment that trips the rejection test
    is re-decoded at every higher temperature in turn. Measured 2026-09-02 on
    the balanced tier, capping it leaves WER unchanged (tiny 6.21%, base 4.53%
    to four decimals; small 3.41% -> 3.38%) and cuts p95 decode latency 26% on
    tiny, 10% on base, and 25% on small.

    beam_size is asserted *absent* on the batch path: measured, and it loses
    (beam 1 costs 0.50 pp for ~15%, the same trade T70 rejected for base
    int8). condition_on_previous_text and vad_filter are explicit: True/False
    is the small-model policy (dropping the conditioning costs 0.20 pp there
    for nothing), and the large models ship False/True from their model.yaml -
    measured 2026-10-01, see batch_decode_options. Pinned so a future edit
    has to bring a measurement, in either direction.
    """
    from myna.testbed.whisper import batch_decode_options, stream_decode_options

    batch = batch_decode_options("en-GB", None)
    assert batch["temperature"] == [0.0, 0.2]
    assert batch["log_prob_threshold"] == -0.5
    assert batch["language"] == "en"  # region subtag dropped for faster-whisper
    assert "beam_size" not in batch
    assert batch["condition_on_previous_text"] is True
    assert batch["vad_filter"] is False

    relaxed = batch_decode_options("en", None, condition_on_previous_text=False, vad_filter=True)
    assert relaxed["condition_on_previous_text"] is False
    assert relaxed["vad_filter"] is True

    # Same ladder on the streaming path. That one is a consistency and
    # robustness choice rather than a measured win: capping it moved the
    # streaming duty cycle 18.2% -> 18.1%, which is nothing.
    stream = stream_decode_options("en", None, beam_size=1)
    assert stream["temperature"] == batch["temperature"]
    assert stream["beam_size"] == 1
    assert stream["word_timestamps"] is True
    assert stream["vad_filter"] is False  # T71: costs accuracy on base


def test_whisper_batch_decode_policy_flags():
    """The batch decode policy flags are tri-state: unset leaves the model's
    profile to decide, and an explicit flag reaches the adapter untouched."""
    import argparse

    from myna.testbed.whisper import FasterWhisperAdapter

    args = parse()
    assert args.batch_condition_on_previous_text is None
    assert args.batch_vad_filter is None

    args = parse("--no-batch-condition-on-previous-text", "--batch-vad-filter")
    assert args.batch_condition_on_previous_text is False
    assert args.batch_vad_filter is True

    adapter = build_adapter(
        argparse.Namespace(
            adapter="whisper",
            model="tiny",
            device="cpu",
            compute_type=None,
            streaming=False,
            batch_condition_on_previous_text=False,
            batch_vad_filter=True,
        )
    )
    assert isinstance(adapter, FasterWhisperAdapter)
    assert adapter._batch_condition_on_previous_text is False
    assert adapter._batch_vad_filter is True

    # No policy flags on the namespace: the CLI must fall through to the
    # adapter's defaults, as with the streaming constants above.
    default_adapter = build_adapter(
        argparse.Namespace(
            adapter="whisper", model="tiny", device="cpu", compute_type=None, streaming=False
        )
    )
    assert default_adapter._batch_condition_on_previous_text is True
    assert default_adapter._batch_vad_filter is False


SNAP_ENV = {snap_adapter.NAME_ENV: "myna-whisper", snap_adapter.INSTANCE_ENV: "myna-whisper_dev"}


async def _serve_until_bound(args, monkeypatch):
    """Run serve() on the fake adapter, recording whether provider.env existed
    when the server was asked to bind."""
    import asyncio

    import myna.core
    from myna.server.cli import serve

    real_serve_unix = myna.core.serve_unix
    env_file_at_bind = []

    def recording_serve_unix(service, socket_path=None, *, sock=None):
        env_file_at_bind.append((args.socket.parent / "provider.env").exists())
        return real_serve_unix(service, socket_path, sock=sock)

    monkeypatch.setattr(myna.core, "serve_unix", recording_serve_unix)
    task = asyncio.ensure_future(serve(args))
    try:
        for _ in range(200):
            if args.socket.exists() or task.done():
                break
            await asyncio.sleep(0.01)
        assert args.socket.exists(), "server did not bind"
    finally:
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task
    return env_file_at_bind


async def test_share_provider_writes_provider_env_before_binding(tmp_path, monkeypatch):
    for key, value in SNAP_ENV.items():
        monkeypatch.setenv(key, value)
    socket = tmp_path / "share" / "provider" / "myna.sock"
    args = build_parser().parse_args(
        ["--socket", str(socket), "--adapter", "fake", "--share-provider"]
    )

    assert await _serve_until_bound(args, monkeypatch) == [True]
    assert (socket.parent / "provider.env").read_text() == (
        "PROVIDER_ID=myna-whisper\nROLE=speech\nUNIX_SOCKET=myna.sock\n"
        f"{snap_adapter.NAME_ENV}=myna-whisper\n{snap_adapter.INSTANCE_ENV}=myna-whisper_dev\n"
    )


async def test_share_provider_needs_no_snap_environment(tmp_path, monkeypatch):
    for key in SNAP_ENV:
        monkeypatch.delenv(key, raising=False)
    socket = tmp_path / "providers" / "whisper" / "myna.sock"
    args = build_parser().parse_args(
        ["--socket", str(socket), "--adapter", "fake", "--share-provider", "--provider-id", "w"]
    )

    assert await _serve_until_bound(args, monkeypatch) == [True]
    assert (socket.parent / "provider.env").read_text() == (
        "PROVIDER_ID=w\nROLE=speech\nUNIX_SOCKET=myna.sock\n"
    )


async def test_without_share_provider_no_env_file_is_written(tmp_path, monkeypatch):
    for key, value in SNAP_ENV.items():
        monkeypatch.setenv(key, value)
    socket = tmp_path / "myna.sock"
    args = build_parser().parse_args(["--socket", str(socket), "--adapter", "fake"])

    assert await _serve_until_bound(args, monkeypatch) == [False]
    assert not (tmp_path / "provider.env").exists()


def test_share_provider_without_an_id_exits_before_binding(tmp_path, monkeypatch):
    monkeypatch.delenv(snap_adapter.NAME_ENV, raising=False)
    socket = tmp_path / "myna.sock"

    with pytest.raises(SystemExit, match="--provider-id"):
        main(["--socket", str(socket), "--adapter", "fake", "--share-provider"])

    assert list(tmp_path.iterdir()) == []


async def test_serve_restores_the_default_signal_disposition(tmp_path):
    """asyncio's wakeup fd outlives the loop it belongs to: loop.close() closes
    the self-pipe before it restores the handlers, so a SIGTERM arriving in that
    window writes to a closed fd ("Bad file descriptor" at teardown). serve()
    must hand the signals back itself while the pipe is still open."""
    import asyncio
    import os
    import signal

    from myna.server.cli import serve

    args = build_parser().parse_args(["--socket", str(tmp_path / "myna.sock"), "--adapter", "fake"])
    task = asyncio.ensure_future(serve(args))
    for _ in range(200):
        if args.socket.exists() or task.done():
            break
        await asyncio.sleep(0.01)
    assert args.socket.exists(), "server did not bind"

    os.kill(os.getpid(), signal.SIGTERM)  # what `snap stop` sends
    await asyncio.wait_for(task, timeout=5)

    assert signal.getsignal(signal.SIGTERM) is signal.SIG_DFL
    assert signal.set_wakeup_fd(-1) == -1, "wakeup fd still points at the closed self-pipe"


def test_indicconformer_takes_its_head_and_the_chunked_streaming_flags():
    from myna.testbed.indicconformer import PARTIAL_CADENCE_S, IndicConformerAdapter

    adapter = build_adapter(parse("--adapter", "indicconformer", "--model", "/m/x-hi"))
    assert isinstance(adapter, IndicConformerAdapter)
    assert adapter.candidate.engine == "onnxruntime-cpu-ctc"
    assert not adapter.streaming
    assert adapter._stream_partial_cadence_s == PARTIAL_CADENCE_S

    adapter = build_adapter(
        parse(
            "--adapter", "indicconformer", "--model", "/m/x-hi", "--streaming",
            "--indicconformer-decoder", "rnnt", "--stream-arm-s", "8",
            "--stream-silence-cut-s", "0.3", "--stream-force-cut-s", "30",
            "--stream-partial-cadence-s", "0",
        )
    )  # fmt: skip
    assert adapter.streaming
    assert adapter.candidate.engine == "onnxruntime-cpu-rnnt"
    assert (adapter._stream_arm_s, adapter._stream_silence_cut_s) == (8.0, 0.3)
    assert (adapter._stream_force_cut_s, adapter._stream_partial_cadence_s) == (30.0, 0.0)


def test_a_device_that_appears_after_start_exits_to_be_restarted(tmp_path, monkeypatch):
    waited: list[tuple[str, float]] = []

    def appeared_late(path, timeout_s):
        waited.append((str(path), timeout_s))
        return True

    monkeypatch.setattr("myna.server.late_device.appeared_late", appeared_late)

    socket = tmp_path / "myna.sock"
    assert main(["--socket", str(socket), "--restart-if-late-device", "/dev/nvidia-uvm"]) == 1
    assert waited == [("/dev/nvidia-uvm", 30.0)]
    assert not socket.exists()


# --- One server, a CPU copy beside the GPU one -------------------------------


def whisper_args(*extra):
    return parse("--adapter", "whisper", "--model", "tiny", *extra)


def test_the_server_reports_the_build_the_flag_the_env_or_the_snap_names(monkeypatch):
    monkeypatch.delenv("MYNA_VERSION", raising=False)
    monkeypatch.delenv(snap_adapter.VERSION_ENV, raising=False)
    monkeypatch.setenv(snap_adapter.VERSION_ENV, "0.3.2+git5.abc")
    assert build_pool(parse("--adapter", "fake")).capabilities().version == "0.3.2+git5.abc"
    monkeypatch.setenv("MYNA_VERSION", "0.4.0")
    assert build_pool(parse("--adapter", "fake")).capabilities().version == "0.4.0"
    pool = build_pool(parse("--adapter", "fake", "--version", "9.9"))
    assert pool.capabilities().version == "9.9"
    monkeypatch.delenv(snap_adapter.VERSION_ENV)
    monkeypatch.delenv("MYNA_VERSION")
    assert build_pool(parse("--adapter", "fake")).capabilities().version is None


def test_without_also_cpu_the_server_has_one_pair(monkeypatch):
    monkeypatch.delenv("MYNA_VERSION", raising=False)
    monkeypatch.delenv(snap_adapter.VERSION_ENV, raising=False)
    pool = build_pool(parse("--adapter", "fake"))

    assert pool.capabilities() == build_adapter(parse("--adapter", "fake")).capabilities()
    assert [life.loaded for life in pool.lifecycles] == [False]


def test_the_engine_a_snap_chose_is_the_default_pair():
    cpu = build_pool(whisper_args())
    gpu = build_pool(whisper_args("--device", "cuda"))

    assert cpu.capabilities().models == ("whisper-tiny",)
    assert cpu.default.pair.engine == "cpu"
    assert gpu.capabilities().models == ("whisper-tiny",)
    assert gpu.default.pair.engine == "gpu"


def test_also_cpu_serves_a_cpu_copy_beside_the_gpu_one():
    pool = build_pool(whisper_args("--device", "cuda", "--compute-type", "float16", "--also-cpu"))

    assert pool.capabilities().models == ("whisper-tiny@gpu", "whisper-tiny@cpu")
    gpu = pool.route("whisper-tiny@gpu")
    cpu = pool.route("whisper-tiny@cpu")
    assert (gpu.life._service._device, gpu.life._service._compute_type) == ("cuda", "float16")
    assert (cpu.life._service._device, cpu.life._service._compute_type) == ("cpu", "float32")


def test_the_cpu_copy_may_load_another_model_dir():
    pool = build_pool(
        parse(
            "--adapter", "parakeet", "--device", "cuda", "--model", "/m/parakeet-fp32",
            "--also-cpu", "--cpu-model", "/m/parakeet-int8",
        )
    )  # fmt: skip

    assert pool.route("parakeet-fp32@gpu").life._service._model_dir == "/m/parakeet-fp32"
    assert pool.route("parakeet-int8@cpu").life._service._model_dir == "/m/parakeet-int8"


def test_a_cpu_copy_with_no_model_dir_of_its_own_uses_the_gpu_ones():
    pool = build_pool(
        parse("--adapter", "parakeet", "--device", "cuda", "--model", "/m/p-fp32", "--also-cpu")
    )

    assert pool.route("p-fp32@cpu").life._service._model_dir == "/m/p-fp32"


def test_also_cpu_without_a_gpu_is_a_configuration_error():
    with pytest.raises(ValueError, match="--also-cpu"):
        build_pool(whisper_args("--also-cpu"))


def test_also_cpu_is_for_the_adapters_with_a_gpu_engine():
    with pytest.raises(ValueError, match="--also-cpu"):
        build_pool(parse("--adapter", "fake", "--device", "cuda", "--also-cpu"))


def test_measured_pairs_carry_their_memory_cost():
    from myna.server.lifecycle import MemoryCost

    pool = build_pool(
        parse("--adapter", "whisper", "--model", "/c/base", "--device", "cuda", "--also-cpu")
    )

    assert pool.route("whisper-base@cpu").cost == MemoryCost(ram=int(0.45 * 1024**3))
    assert pool.route("whisper-base@gpu").cost == MemoryCost(
        ram=int(0.73 * 1024**3), vram=int(0.32 * 1024**3)
    )


def test_a_snap_model_component_name_carries_the_same_cost():
    from myna.server.lifecycle import MemoryCost

    pool = build_pool(
        parse(
            "--adapter",
            "whisper",
            "--model",
            f"{snap_adapter.MOUNT_ROOT}/myna-whisper/components/x1/model-base",
            "--device",
            "cuda",
            "--also-cpu",
        )
    )

    assert pool.route("whisper-model-base@cpu").cost == MemoryCost(ram=int(0.45 * 1024**3))
    assert pool.route("whisper-model-base@gpu").cost == MemoryCost(
        ram=int(0.73 * 1024**3), vram=int(0.32 * 1024**3)
    )


def test_a_pair_nobody_measured_has_no_cost_to_refuse_on():
    pool = build_pool(
        parse("--adapter", "whisper", "--model", "/c/small", "--device", "cuda", "--also-cpu")
    )

    assert pool.route("whisper-small@gpu").cost is None
    assert pool.route("whisper-small@cpu").cost is None


async def test_serve_drives_each_pair_from_the_pool(tmp_path, monkeypatch):
    import myna.server.cli as cli

    seen = []
    real = cli.build_pool

    def spying(args):
        pool = real(args)
        seen.append(pool)
        return pool

    monkeypatch.setattr(cli, "build_pool", spying)
    args = parse("--adapter", "fake", "--sleep-idle-seconds", "30")
    args.socket = tmp_path / "myna.sock"

    await _serve_until_bound(args, monkeypatch)

    assert len(seen) == 1


def test_the_npu_adapter_takes_its_model_and_runtime_directories():
    from myna.testbed.amd_npu import AmdNpuWhisperAdapter

    adapter = build_adapter(
        parse("--adapter", "amd-npu", "--model", "/c/model", "--npu-runtime", "/c/runtime")
    )

    assert isinstance(adapter, AmdNpuWhisperAdapter)
    assert (adapter._model_dir, adapter._runtime_dir) == (Path("/c/model"), Path("/c/runtime"))
    assert adapter.candidate.engine == "amd-npu"


@pytest.mark.parametrize(
    ("extra", "reason"),
    [
        (("--npu-runtime", "/c/runtime"), "--model"),
        (("--model", "/c/model"), "--npu-runtime"),
        (("--model", "/c/model", "--npu-runtime", "/c/runtime", "--streaming"), "batch only"),
    ],
)
def test_the_npu_adapter_refuses_an_incomplete_configuration(extra, reason):
    with pytest.raises(ValueError, match=reason):
        build_adapter(parse("--adapter", "amd-npu", *extra))


async def test_an_adapter_that_verifies_its_device_does_so_at_start_without_delaying_the_bind(
    tmp_path, monkeypatch
):
    """The NPU engine checks its NPU at start, in the background: a session
    arriving meanwhile waits on the verdict, not on a socket that is not
    there yet."""
    import asyncio

    from myna.server import cli
    from myna.testbed.fake import FakeAdapter

    started, release, cancelled = asyncio.Event(), asyncio.Event(), []

    class Verifying(FakeAdapter):
        async def verify(self):
            started.set()
            try:
                await release.wait()
            except asyncio.CancelledError:
                cancelled.append(True)
                raise

    monkeypatch.setattr(cli, "build_adapter", lambda args: Verifying())
    args = build_parser().parse_args(["--socket", str(tmp_path / "myna.sock"), "--adapter", "fake"])
    task = asyncio.ensure_future(cli.serve(args))
    for _ in range(200):
        if args.socket.exists() or task.done():
            break
        await asyncio.sleep(0.01)

    assert args.socket.exists(), "the bind waited for the verdict"
    await asyncio.wait_for(started.wait(), timeout=5)
    task.cancel()
    with contextlib.suppress(asyncio.CancelledError):
        await task
    assert cancelled == [True], "a shutdown left the check running"


async def test_preload_loads_after_the_bind_so_a_capability_scan_is_answered(tmp_path, monkeypatch):
    """--preload moves the model load off the first press, not in front of the
    socket: a scan during the load would otherwise time out and list the model
    as silent."""
    import asyncio

    from myna.server import cli
    from myna.testbed.fake import FakeAdapter

    started, release, loaded = asyncio.Event(), asyncio.Event(), []

    class Loading(FakeAdapter):
        async def _load_model(self):
            started.set()
            await release.wait()
            loaded.append(True)

    monkeypatch.setattr(cli, "build_adapter", lambda args: Loading())
    args = build_parser().parse_args(
        ["--socket", str(tmp_path / "myna.sock"), "--adapter", "fake", "--preload"]
    )
    task = asyncio.ensure_future(cli.serve(args))
    for _ in range(200):
        if args.socket.exists() or task.done():
            break
        await asyncio.sleep(0.01)

    assert args.socket.exists(), "the bind waited for the model load"
    await asyncio.wait_for(started.wait(), timeout=5)
    release.set()
    for _ in range(200):
        if loaded:
            break
        await asyncio.sleep(0.01)
    assert loaded == [True]
    task.cancel()
    with contextlib.suppress(asyncio.CancelledError):
        await task


def test_a_daemon_asks_an_engine_to_preload_through_the_environment(monkeypatch):
    base = ["--socket", "/tmp/x.sock", "--adapter", "fake"]
    monkeypatch.delenv("MYNA_PRELOAD", raising=False)
    assert build_parser().parse_args(base).preload is False
    monkeypatch.setenv("MYNA_PRELOAD", "1")
    assert build_parser().parse_args(base).preload is True


def test_with_no_idle_timer_the_models_stay_until_memory_runs_low():
    args = build_parser().parse_args(["--socket", "/tmp/x.sock", "--adapter", "fake"])
    assert args.memory_floor_mb == 1024
