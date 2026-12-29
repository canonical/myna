"""The NPU Whisper adapter's session behaviour, against a fake engine: what
reaches the wire, what the decoder is prompted with, loading and unloading,
and how failures surface."""

from __future__ import annotations

import asyncio
import threading

import numpy as np
import pytest
from _amd_npu_fakes import FakeEngine, fake_features, tokenizer

from myna.core import (
    PHASE_PREPARING,
    PHASE_READY,
    AudioFormat,
    Disposition,
    PcmChunk,
    SessionConfig,
    TranscriptionDone,
    TranscriptionError,
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.testbed import amd_npu
from myna.testbed.amd_npu import decode as d
from myna.testbed.amd_npu.engine import NpuError

RATE = 16_000
FORMAT = AudioFormat(sample_rate_hz=RATE, channels=1, sample_width_bytes=2)
EN = d.FIRST_LANGUAGE
DE = d.FIRST_LANGUAGE + 2


@pytest.fixture(autouse=True)
def _features(monkeypatch):
    fake_features(monkeypatch)


class ScriptedEngine(FakeEngine):
    """Says the next script for each window it encodes."""

    def __init__(self, scripts: list[str], tok, **kwargs) -> None:
        super().__init__([], **kwargs)
        self._scripts = [tok.encode(s) for s in scripts]

    def encode(self, mel):
        self.text = self._scripts[min(len(self.encoded), len(self._scripts) - 1)]
        super().encode(mel)


def _speech(seconds: float) -> np.ndarray:
    t = np.arange(round(seconds * RATE)) / RATE
    return (0.3 * np.sin(2 * np.pi * 300 * t)).astype(np.float32)


def _pcm(*parts: np.ndarray) -> bytes:
    return (np.concatenate(parts) * 32767).astype("<i2").tobytes()


async def _chunks(pcm: bytes, seconds: float = 0.5):
    step = round(seconds * RATE) * 2
    for i in range(0, len(pcm), step):
        yield PcmChunk(data=pcm[i : i + step], format=FORMAT)


def _keep_all(samples):
    return samples


def _audible(samples):
    """A VAD for the fakes: audio louder than a whisper is speech."""
    return samples if len(samples) and np.abs(samples).max() > 0.01 else samples[:0]


class Harness:
    def __init__(
        self,
        scripts=(" Hello world.",),
        *,
        speech_filter=_keep_all,
        device=(None, "1.1.2.64"),
        known=(),
        **engine,
    ):
        self.tok = tokenizer()
        self.engines: list[ScriptedEngine] = []
        self.loads: list[tuple] = []
        self.scripts = list(scripts)
        self.engine_kwargs = engine
        self.device_checks = 0
        self.known_checks: list[ScriptedEngine] = []
        self.known = list(known)

        def device_check():
            self.device_checks += 1
            return device

        def known_answer(engine, tok):
            assert tok is self.tok
            self.known_checks.append(engine)
            verdict = self.known.pop(0) if self.known else None
            if isinstance(verdict, Exception):
                raise verdict
            return verdict

        def factory(runtime, model):
            self.loads.append((runtime, model))
            self.engines.append(ScriptedEngine(self.scripts, self.tok, **self.engine_kwargs))
            return self.engines[-1]

        self.adapter = amd_npu.AmdNpuWhisperAdapter(
            "/c/model-large-v3-turbo-npu",
            "/c/amd-npu-runtime",
            engine_factory=factory,
            tokenizer_factory=self._tokenizer,
            speech_filter=speech_filter,
            device_check=device_check,
            known_answer=known_answer,
        )

    def _tokenizer(self, path):
        assert path == "/c/model-large-v3-turbo-npu/tokenizer.json"
        return self.tok

    @property
    def engine(self) -> ScriptedEngine:
        return self.engines[-1]

    async def run(self, pcm=None, **config):
        events: list[object] = []

        async def emit(event):
            events.append(event)

        cfg = SessionConfig(audio_format=config.pop("audio_format", FORMAT), **config)
        await self.adapter.run_session(cfg, _chunks(_pcm(_speech(3)) if pcm is None else pcm), emit)
        return events

    def prompts(self) -> list[list[int]]:
        """What each decode fed before its text."""
        runs = [seq for seq in self.engine.fed if d.NO_TIMESTAMPS in seq]
        return [seq[: seq.index(d.NO_TIMESTAMPS) + 1] for seq in runs]


def _text(events) -> str:
    done = [e for e in events if isinstance(e, TranscriptionDone)]
    assert len(done) == 1, events
    return done[0].text


async def test_a_session_loads_says_ready_and_commits_one_final():
    h = Harness()
    events = await h.run(language="en")

    phases = [e.phase for e in events if isinstance(e, TranscriptionProgress)]
    assert phases[:2] == [PHASE_PREPARING, PHASE_READY]
    finals = [e for e in events if isinstance(e, TranscriptionFinal)]
    assert [f.text for f in finals] == ["Hello world."]
    assert finals[0].disposition == Disposition.COMMITTED
    assert finals[0].segments == ()
    assert _text(events) == "Hello world."
    assert h.loads == [
        (amd_npu.Path("/c/amd-npu-runtime"), amd_npu.Path("/c/model-large-v3-turbo-npu"))
    ]


async def test_the_language_is_forced_by_its_whisper_code():
    h = Harness()
    await h.run(language="de-AT")
    assert h.prompts() == [[d.SOT, DE, d.TRANSCRIBE, d.NO_TIMESTAMPS]]


async def test_an_unknown_language_fails_the_session():
    h = Harness()
    events = await h.run(language="tlh")
    assert isinstance(events[-1], TranscriptionError)
    assert events[-1].code == "inference_failed"
    assert "'tlh'" in events[-1].message


async def test_the_detected_language_carries_to_the_next_region():
    h = Harness(scripts=(" Eins.", " Zwei."), language=DE)
    pcm = _pcm(_speech(21), np.zeros(RATE, np.float32), _speech(3))

    events = await h.run(pcm)

    assert _text(events) == "Eins. Zwei."
    assert [p[-3] for p in h.prompts()] == [DE, DE]
    assert sum(seq == [d.SOT] for seq in h.engine.fed) == 1, "detected once"


async def test_committed_text_and_the_terminal_say_the_language_heard():
    h = Harness(language=DE)
    events = await h.run()

    (final,) = [e for e in events if isinstance(e, TranscriptionFinal)]
    assert final.language == "de"
    assert [e.language for e in events if isinstance(e, TranscriptionDone)] == ["de"]


async def test_a_forced_language_is_reported_too():
    events = await Harness().run(language="en")

    assert [e.language for e in events if isinstance(e, TranscriptionFinal)] == ["en"]


async def test_every_region_of_a_session_reports_the_language_detected_first():
    h = Harness(scripts=(" Eins.", " Zwei."), language=DE)
    pcm = _pcm(_speech(21), np.zeros(RATE, np.float32), _speech(3))

    events = await h.run(pcm)

    assert [e.language for e in events if isinstance(e, TranscriptionFinal)] == ["de", "de"]


async def test_silence_reports_no_language():
    h = Harness(speech_filter=_audible)
    events = await h.run(_pcm(np.zeros(3 * RATE, np.float32)), language="en")

    assert [e.language for e in events if isinstance(e, TranscriptionDone)] == [None]


async def test_regions_fit_one_window_and_carry_the_committed_text():
    h = Harness(scripts=(" One two.", " Three."))
    pcm = _pcm(_speech(21), np.zeros(RATE, np.float32), _speech(3))

    events = await h.run(pcm, language="en", prompt="Earlier")

    assert len(h.engine.encoded) == 2
    first, second = h.prompts()
    assert first[:-4] == [d.SOT_PREV, *h.tok.encode(" Earlier")]
    assert second[:-4] == [d.SOT_PREV, *h.tok.encode(" Earlier"), *h.tok.encode(" One two.")]
    assert [e.text for e in events if isinstance(e, TranscriptionFinal)] == ["One two.", " Three."]


async def test_pause_free_speech_is_cut_inside_one_window():
    h = Harness(scripts=(" a",))
    await h.run(_pcm(_speech(70)), language="en")
    assert len(h.engine.encoded) == 3  # forced at 28 s, then 27 s steps


async def test_the_previous_text_is_capped_to_its_newest_tokens():
    h = Harness()
    prompt_text = " ".join(f"p{k}" for k in range(100))
    await h.run(language="en", prompt=prompt_text)

    (prompt,) = h.prompts()
    fed = prompt[1:-4]
    assert len(fed) == amd_npu.PROMPT_TOKENS
    assert fed == h.tok.encode(" " + prompt_text)[-amd_npu.PROMPT_TOKENS :]


@pytest.mark.parametrize("prompt", [None, "", "  "])
async def test_no_prompt_feeds_no_previous_text(prompt):
    h = Harness()
    await h.run(language="en", prompt=prompt)
    assert h.prompts() == [[d.SOT, EN, d.TRANSCRIBE, d.NO_TIMESTAMPS]]


async def test_a_word_the_overlap_repeats_is_committed_once_and_prompts_once():
    h = Harness(scripts=(" one two three", " three four six", " five"))
    events = await h.run(_pcm(_speech(60)), language="en")

    assert [e.text for e in events if isinstance(e, TranscriptionFinal)] == [
        "one two three",
        " four six",
        " five",
    ]
    third = h.prompts()[2]
    assert third[1:-4] == h.tok.encode(" one two three four six")


async def test_a_silent_window_says_nothing():
    h = Harness(scripts=(" you",), no_speech=25.0, confidence=0.2)
    assert _text(await h.run(language="en")) == ""


async def test_audio_without_speech_never_reaches_the_npu():
    h = Harness(speech_filter=_audible)
    events = await h.run(_pcm(np.zeros(3 * RATE, np.float32)), language="en")
    assert _text(events) == ""
    assert h.engine.encoded == []


async def test_only_the_speech_is_encoded():
    seen = []

    def speech_only(samples):
        seen.append(len(samples))
        return samples[: RATE // 2]

    from myna.testbed.amd_npu.frontend import log_mel

    pcm = _pcm(_speech(3))
    h = Harness(speech_filter=speech_only)
    await h.run(pcm, language="en")

    assert seen == [3 * RATE]
    heard = np.frombuffer(pcm[:RATE], "<i2").astype(np.float32) / 32768
    assert (h.engine.encoded[0] == log_mel(heard)).all()


@pytest.mark.parametrize("granularity", ["segment", "word"])
async def test_timestamps_span_the_region(granularity):
    h = Harness(scripts=(" Hi there.",))
    events = await h.run(language="en", timestamp_granularity=granularity)
    (final,) = [e for e in events if isinstance(e, TranscriptionFinal)]
    (segment,) = final.segments
    assert (segment.start, segment.end, segment.text) == (0.0, 3.0, "Hi there.")
    assert -0.1 < segment.score < 0


async def test_translation_is_refused():
    h = Harness()
    events = await h.run(language="en", output_language="fr")
    assert [type(e) for e in events] == [TranscriptionError]
    assert events[0].code == "unsupported_translation"
    assert events[0].message == "this engine transcribes; it does not translate"
    assert h.loads == []


async def test_asking_for_the_input_language_is_not_translation():
    h = Harness()
    assert _text(await h.run(language="en-GB", output_language="en")) == "Hello world."


@pytest.mark.parametrize(
    ("fmt", "got"),
    [
        (AudioFormat(sample_rate_hz=48_000), "48000 Hz 1ch 16-bit"),
        (AudioFormat(channels=2), "16000 Hz 2ch 16-bit"),
        (AudioFormat(sample_width_bytes=4), "16000 Hz 1ch 32-bit"),
    ],
)
async def test_off_format_audio_is_refused(fmt, got):
    h = Harness()
    events = await h.run(audio_format=fmt)
    assert [(e.code, e.message) for e in events] == [
        ("unsupported_audio_format", f"need 16000 Hz mono S16LE, got {got}")
    ]


async def test_a_failed_load_fails_the_session_and_the_next_one_retries():
    h = Harness()
    calls = []

    def broken(runtime, model):
        calls.append(runtime)
        raise NpuError("HRX device init failed")

    h.adapter._engine_factory = broken
    events = await h.run(language="en")
    assert events[-1].code == "inference_failed"
    assert "HRX device init failed" in events[-1].message
    await h.run(language="en")
    assert len(calls) == 2


async def test_an_npu_failure_mid_decode_replaces_the_engine():
    h = Harness(fail_on="encode", close_error=True)
    events = await h.run(language="en")

    assert (events[-1].code, events[-1].message) == ("inference_failed", "NpuError: encode failed")
    assert h.engine.closed == 1
    h.engine_kwargs = {}
    assert _text(await h.run(language="en")) == "Hello world."
    assert len(h.loads) == 2


async def test_unload_destroys_the_engine_and_the_next_session_reloads():
    h = Harness()
    await h.run(language="en")
    first = h.engine

    await h.adapter.unload()
    await h.adapter.unload()

    assert first.closed == 1
    await h.run(language="en")
    assert len(h.loads) == 2
    assert h.engine is not first


OLD_FIRMWARE = (
    "the NPU firmware 1.0.0.166 is older than 1.1, which the AMD NPU libraries need "
    "(update linux-firmware; on Ubuntu 24.04 see LP: #2170403)"
)
GARBAGE = "the NPU transcribed a known clip as '!!!!' (100% WER)"


async def test_the_first_load_checks_the_device_then_the_engine_it_serves_on():
    h = Harness()
    await h.run(language="en")
    assert _text(await h.run(language="en")) == "Hello world."

    assert h.device_checks == 1
    assert h.known_checks == h.engines
    assert len(h.loads) == 1
    assert h.engine.closed == 0


async def test_an_unusable_npu_fails_every_session_with_its_reason_and_never_loads():
    h = Harness(device=(OLD_FIRMWARE, "1.0.0.166"))
    for _ in range(2):
        events = await h.run(language="en")
        assert events[-1] == TranscriptionError(
            code="inference_failed",
            message=f"no usable AMD NPU (firmware 1.0.0.166): {OLD_FIRMWARE}",
        )
        assert not any(isinstance(e, TranscriptionDone) for e in events)
    assert h.loads == []
    assert h.device_checks == 1


async def test_an_engine_that_answers_garbage_is_closed_and_refused_for_good():
    h = Harness(known=[GARBAGE], close_error=True)
    events = await h.run(language="en")

    assert events[-1] == TranscriptionError(
        code="inference_failed", message=f"no usable AMD NPU (firmware 1.1.2.64): {GARBAGE}"
    )
    assert h.engine.encoded == []
    assert h.engine.closed == 1
    await h.run(language="en")
    assert len(h.loads) == 1
    assert h.device_checks == 1


async def test_an_engine_failing_the_known_answer_is_checked_again_next_session():
    """An NPU error is no verdict on the NPU: the next session retries, as a
    failed load does."""
    h = Harness(known=[NpuError("encode failed")], close_error=True)
    events = await h.run(language="en")

    assert (events[-1].code, events[-1].message) == ("inference_failed", "NpuError: encode failed")
    assert h.engine.closed == 1
    h.engine_kwargs = {}
    assert _text(await h.run(language="en")) == "Hello world."
    assert h.known_checks == h.engines
    assert len(h.engines) == 2


async def test_a_reload_after_an_idle_unload_is_not_checked_again():
    h = Harness()
    await h.run(language="en")
    await h.adapter.unload()
    await h.run(language="en")
    assert len(h.loads) == 2
    assert len(h.known_checks) == 1
    assert h.device_checks == 1


async def test_verify_checks_then_frees_its_engine_and_the_first_session_loads_afresh(caplog):
    caplog.set_level("INFO", logger="myna.testbed.amd_npu")
    h = Harness()
    await h.adapter.verify()

    assert h.known_checks == h.engines
    assert len(h.loads) == 1
    assert h.engine.closed == 1
    assert [r.getMessage() for r in caplog.records] == ["the AMD NPU passed its checks"]
    assert h.adapter.capabilities().runtime["fastflowlm"] == "v-test"
    assert _text(await h.run(language="en")) == "Hello world."
    assert len(h.loads) == 2
    assert h.engine.closed == 0
    assert len(h.known_checks) == 1
    assert h.device_checks == 1


async def test_verify_passes_even_when_closing_its_checked_engine_fails(caplog):
    caplog.set_level("INFO", logger="myna.testbed.amd_npu")
    h = Harness(close_error=True)
    await h.adapter.verify()

    assert h.engine.closed == 1
    assert [r.getMessage() for r in caplog.records] == ["the AMD NPU passed its checks"]


async def test_a_session_during_verify_waits_for_it_then_loads_its_own_engine():
    h = Harness()
    build = h.adapter._build
    started, release = threading.Event(), threading.Event()

    def held():
        started.set()
        release.wait(5)
        return build()

    h.adapter._build = held
    verifying = asyncio.ensure_future(h.adapter.verify())
    await asyncio.to_thread(started.wait, 5)
    session = asyncio.ensure_future(h.run(language="en"))
    await asyncio.sleep(0.05)
    assert not session.done()
    release.set()
    await verifying
    assert _text(await session) == "Hello world."
    checked, serving = h.engines
    assert checked.closed == 1
    assert serving.closed == 0
    assert h.known_checks == [checked]


async def test_verify_after_a_session_leaves_its_engine_alone(caplog):
    caplog.set_level("INFO", logger="myna.testbed.amd_npu")
    h = Harness()
    await h.run(language="en")
    await h.adapter.verify()

    assert len(h.loads) == 1
    assert h.engine.closed == 0
    assert [r.getMessage() for r in caplog.records] == ["the AMD NPU passed its checks"]


async def test_verify_logs_an_unusable_npu_without_raising(caplog):
    h = Harness(device=(OLD_FIRMWARE, "1.0.0.166"))
    await h.adapter.verify()
    (record,) = caplog.records
    assert record.levelname == "ERROR"
    assert record.getMessage().startswith("no usable AMD NPU (firmware 1.0.0.166): the NPU")


async def test_verify_logs_an_engine_that_fails_to_load_and_leaves_it_to_a_session(caplog):
    h = Harness()

    def broken(runtime, model):
        raise NpuError("HRX device init failed")

    h.adapter._engine_factory = broken
    await h.adapter.verify()
    (record,) = caplog.records
    assert (record.levelname, record.getMessage()) == (
        "ERROR",
        "the NPU engine failed to load; the next session tries again",
    )
    assert "HRX device init failed" in caplog.text


async def test_by_default_the_adapter_applies_the_probe(monkeypatch):
    from myna.server import npu_probe

    seen = []
    engine, tok = FakeEngine([]), object()
    monkeypatch.setattr(npu_probe, "device_verdict", lambda: ("no NPU here", None))
    monkeypatch.setattr(
        npu_probe, "known_answer_wrong_because", lambda e, t: seen.append((e, t)) or GARBAGE
    )
    adapter = amd_npu.AmdNpuWhisperAdapter(
        "/m", "/r", engine_factory=lambda r, m: engine, tokenizer_factory=lambda p: tok
    )
    with pytest.raises(amd_npu.NpuUnusable, match=r"^no usable AMD NPU: no NPU here$"):
        await adapter._load_model()

    monkeypatch.setattr(npu_probe, "device_verdict", lambda: (None, "1.1.2.64"))
    adapter = amd_npu.AmdNpuWhisperAdapter(
        "/m", "/r", engine_factory=lambda r, m: engine, tokenizer_factory=lambda p: tok
    )
    with pytest.raises(amd_npu.NpuUnusable, match="known clip"):
        await adapter._load_model()
    assert seen == [(engine, tok)]


async def test_capabilities_are_honest(monkeypatch):
    import sys
    import types

    from myna.testbed.whisper import WHISPER_FORMAT

    monkeypatch.setitem(sys.modules, "tokenizers", types.SimpleNamespace(__version__="9.9"))
    h = Harness()
    caps = h.adapter.capabilities()
    assert caps.input_formats == (WHISPER_FORMAT,)
    assert caps.runtime["tokenizers"] == "9.9"
    assert (caps.translation, caps.streaming, caps.punctuation) == (False, False, True)
    assert caps.keywords is True
    assert caps.timestamps is True
    assert caps.languages == ("*",)
    assert caps.models == ("whisper-model-large-v3-turbo-npu",)
    assert caps.runtime["device"] == "npu"
    assert "fastflowlm" not in caps.runtime
    await h.run(language="en")
    assert h.adapter.capabilities().runtime["fastflowlm"] == "v-test"
    assert h.adapter.streaming is False
    assert h.adapter.candidate.id == "whisper-model-large-v3-turbo-npu/amd-npu/commit-on-finalize"


async def test_a_slow_load_keeps_the_client_informed(monkeypatch):
    monkeypatch.setattr(amd_npu, "_LOAD_HEARTBEAT_SECONDS", 0.01)
    h = Harness()
    build = h.adapter._build

    def slow():
        import time

        time.sleep(0.05)
        return build()

    h.adapter._build = slow
    events = await h.run(language="en")
    preparing = [e for e in events if getattr(e, "phase", None) == PHASE_PREPARING]
    assert len(preparing) >= 2


async def test_concurrent_sessions_take_turns_on_the_npu():
    h = Harness()
    await asyncio.gather(h.run(language="en"), h.run(language="en"))
    assert len(h.loads) == 1
    assert len(h.engine.encoded) == 2


def test_silero_strips_what_faster_whispers_vad_calls_silence(monkeypatch):
    import sys
    import types

    calls = []

    def get_speech_timestamps(samples, options):
        calls.append(options)
        return [{"start": 1, "end": 3}, {"start": 5, "end": 6}] if samples.any() else []

    def collect_chunks(samples, chunks):
        return [samples[c["start"] : c["end"]] for c in chunks], None

    vad = types.SimpleNamespace(
        VadOptions=lambda: "defaults",
        get_speech_timestamps=get_speech_timestamps,
        collect_chunks=collect_chunks,
    )
    monkeypatch.setitem(sys.modules, "faster_whisper", types.SimpleNamespace(vad=vad))
    monkeypatch.setitem(sys.modules, "faster_whisper.vad", vad)

    audio = np.arange(8, dtype=np.float32)
    speech = amd_npu._silero_speech(audio)
    assert speech.tolist() == [1.0, 2.0, 5.0]
    assert speech.dtype == np.float32
    silence = amd_npu._silero_speech(np.zeros(8, np.float32))
    assert silence.size == 0
    assert silence.dtype == np.float32
    assert calls == ["defaults", "defaults"]


# --- Keywords: the decode never sees them; near misses are scored after -----


def _favouring(h: Harness, text: str, bonus: float) -> None:
    """Make the engine find ``text``'s one token this plausible anywhere."""
    (token,) = h.tok.encode(text)
    h.engine_kwargs["favour"] = {token: bonus}


async def test_a_near_miss_the_npu_nearly_supports_becomes_the_keyword():
    h = Harness([" I use pype wire."])
    _favouring(h, " PipeWire.", 10.0)

    events = await h.run(language="en", keywords=("PipeWire",))

    assert _text(events) == "I use PipeWire."
    assert len(h.engine.encoded) == 1, "scored over the decoded window, never re-encoded"
    assert h.prompts()[0][:-4] == [d.SOT_PREV, *h.tok.encode(" PipeWire.")], "keywords prompt"


async def test_a_near_miss_the_npu_does_not_support_stays_as_heard():
    h = Harness([" I use pype wire."])

    events = await h.run(language="en", keywords=("PipeWire",))

    assert _text(events) == "I use pype wire."


async def test_a_keyword_heard_but_for_case_is_written_as_listed():
    h = Harness([" I use pipewire daily."])

    events = await h.run(language="en", keywords=("PipeWire",))

    assert _text(events) == "I use PipeWire daily."


async def test_the_corrected_text_is_what_the_next_region_is_prompted_with():
    h = Harness([" I use pipewire.", " It works."])
    pcm = _pcm(_speech(21), np.zeros(RATE, np.float32), _speech(3))

    await h.run(pcm, language="en", keywords=("PipeWire",))

    assert len(h.engine.encoded) == 2
    assert h.prompts()[-1][:-4] == [
        d.SOT_PREV,
        *h.tok.encode(" PipeWire."),
        *h.tok.encode(" I use PipeWire."),
    ]


async def test_without_keywords_a_window_costs_no_extra_npu_steps():
    h = Harness([" I use pype wire."])

    await h.run(language="en")

    assert len(h.engine.fed) == 2, "the encode, then one decode"
