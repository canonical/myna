"""The amd-npu engine on a real XDNA2 NPU.

Gated: set MYNA_NPU_TESTS=1 with MYNA_NPU_MODEL (config.json, tokenizer.json,
model.q4nx) and MYNA_NPU_RUNTIME (lib/ with libmyna_npu_whisper.so and the
AMD libraries, xclbins/). With the gate set, a missing NPU or runtime fails
these tests; leaving it unset skips them. Needs the whisper extra for the
VAD. The default 8 MiB RLIMIT_MEMLOCK is enough: HRX 2026.10.13 maps its
buffers MAP_LOCKED only when it can.
"""

from __future__ import annotations

import contextlib
import os
from pathlib import Path

import numpy as np
import pytest

from myna.core import AudioFormat, PcmChunk, SessionConfig, TranscriptionDone, TranscriptionError
from myna.server import npu_probe

pytestmark = pytest.mark.skipif(
    os.environ.get("MYNA_NPU_TESTS") != "1",
    reason="NPU hardware tests: set MYNA_NPU_TESTS=1, MYNA_NPU_MODEL and MYNA_NPU_RUNTIME",
)

RATE = 16_000
FORMAT = AudioFormat(sample_rate_hz=RATE, channels=1, sample_width_bytes=2)


@pytest.fixture(scope="module")
def dirs() -> tuple[Path, Path]:
    model, runtime = os.environ.get("MYNA_NPU_MODEL"), os.environ.get("MYNA_NPU_RUNTIME")
    assert model and runtime, "MYNA_NPU_TESTS=1 needs MYNA_NPU_MODEL and MYNA_NPU_RUNTIME"
    return Path(model), Path(runtime)


def _clip() -> np.ndarray:
    import wave

    with wave.open(str(npu_probe._CLIP)) as clip:
        return np.frombuffer(clip.readframes(clip.getnframes()), "<i2")


async def _session(adapter, pcm: bytes, **config) -> list[object]:
    events: list[object] = []

    async def chunks():
        step = RATE  # 0.5 s of s16
        for i in range(0, len(pcm), step):
            yield PcmChunk(data=pcm[i : i + step], format=FORMAT)

    async def emit(event):
        events.append(event)

    await adapter.run_session(SessionConfig(audio_format=FORMAT, **config), chunks(), emit)
    return events


def test_the_probe_passes_on_this_machine(dirs):
    model, runtime = dirs
    assert npu_probe.main(["--model", str(model), "--npu-runtime", str(runtime)]) == 0


def test_the_amdxdna_queries_answer_on_this_machine():
    """The ioctl layouts the unit tests fake, against the real driver."""
    reason, node, _ = npu_probe.device_unusable_because(npu_probe.MACHINE, npu_probe.query_npu)
    assert reason is None, reason
    info = npu_probe.query_npu(node)
    assert info.firmware >= (1, 1, 0, 0)
    assert info.columns >= 8
    assert info.driver is not None and info.driver >= (0, 6)


def test_a_reset_decoder_replays_the_same_window(dirs):
    """clear_context keeps the encoder output: fallback and language
    detection decode one window twice without encoding it again."""
    from myna.testbed.amd_npu.decode import Decoder, Tokenizer
    from myna.testbed.amd_npu.engine import NpuEngine
    from myna.testbed.amd_npu.frontend import log_mel

    model, runtime = dirs
    tok = Tokenizer.from_file(str(model / "tokenizer.json"))
    decoder = Decoder(tok, temperatures=(0.0,), log_prob_threshold=-1.0)
    engine = NpuEngine(runtime, model)
    try:
        engine.encode(log_mel(_clip().astype(np.float32) / 32768))
        first = decoder._run(engine, [50258, 50259, 50360, 50364], 50259, 0.0)
        again = decoder._run(engine, [50258, 50259, 50360, 50364], 50259, 0.0)
    finally:
        engine.close()
    assert first.tokens == again.tokens
    assert npu_probe.KNOWN_ANSWER in tok.decode(first.tokens).lower().replace(",", "")


async def test_the_adapter_transcribes_unloads_and_reloads(dirs):
    from myna.testbed.amd_npu import AmdNpuWhisperAdapter

    model, runtime = dirs
    adapter = AmdNpuWhisperAdapter(str(model), str(runtime))
    pcm = _clip().tobytes()
    try:
        for _cycle in range(2):
            events = await _session(adapter, pcm, language="en")
            assert not [e for e in events if isinstance(e, TranscriptionError)], events
            (done,) = [e for e in events if isinstance(e, TranscriptionDone)]
            assert "husband" in done.text.lower()
            await adapter.unload()
        silence = await _session(adapter, bytes(3 * RATE * 2))
        assert [e.text for e in silence if isinstance(e, TranscriptionDone)] == [""]
    finally:
        await adapter.unload()


def _npu_memory() -> int:
    """Bytes the amdxdna driver holds for this process (accel fdinfo)."""
    total = 0
    for info in Path("/proc/self/fdinfo").iterdir():
        with contextlib.suppress(OSError):
            fields = dict(
                line.split(":", 1) for line in info.read_text().splitlines() if ":" in line
            )
            if fields.get("drm-driver", "").strip().startswith("amdxdna"):
                value, unit = fields["drm-total-memory"].split()
                total += int(value) * {"KiB": 1 << 10, "MiB": 1 << 20, "GiB": 1 << 30}[unit]
    return total


async def test_verify_checks_this_npu_then_frees_it_and_the_first_session_loads_afresh(
    dirs, caplog
):
    from myna.testbed.amd_npu import AmdNpuWhisperAdapter
    from myna.testbed.amd_npu.engine import NpuEngine

    caplog.set_level("INFO")
    model, runtime = dirs
    loads = []

    def counted(runtime_dir, model_dir):
        loads.append(runtime_dir)
        return NpuEngine(runtime_dir, model_dir)

    adapter = AmdNpuWhisperAdapter(str(model), str(runtime), engine_factory=counted)
    try:
        await adapter.verify()
        assert "the AMD NPU passed its checks" in caplog.text
        assert len(loads) == 1
        assert _npu_memory() < 128 << 20
        events = await _session(adapter, _clip().tobytes(), language="en")
        (done,) = [e for e in events if isinstance(e, TranscriptionDone)]
        assert npu_probe.KNOWN_ANSWER in done.text.lower().replace(",", "")
        assert len(loads) == 2
        assert _npu_memory() > 512 << 20
    finally:
        await adapter.unload()
