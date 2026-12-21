"""Offline unit tests for the FunASR / SenseVoice-Small adapter (feature 009).

Neither ONNX Runtime nor the staged model is needed: these exercise the code
that lives in the *adapter* rather than the runtime - constructor validation,
capabilities, model-dir discovery, quantization auto-detect, the cold-load
heartbeat, warm-up, tag stripping, the s16le->float32 buffer contract, and the
buffer->final->done finalisation. The real decode is left to the quickstart
hardware scenarios; stubbing SenseVoice here would assert call shapes, not
behaviour.

The format-rejection invariant is checked with Hypothesis over a wide input
space (the "symmetric across rate/channels/width" promise), like the other
adapters.
"""

import array
import asyncio
import sys
import time
import types
from types import SimpleNamespace

import pytest
from hypothesis import assume, given
from hypothesis import strategies as st

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.core import (
    PHASE_PREPARING,
    PHASE_READY,
    PHASE_TRANSCRIBING,
    AudioFormat,
    Disposition,
    PcmChunk,
    SessionConfig,
    TranscriptionDone,
    TranscriptionError,
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.testbed import funasr as funasr_mod
from myna.testbed.funasr import (
    FUNASR_FORMAT,
    FUNASR_RATE,
    FunasrAdapter,
    _default_model_dir,
    _is_speech,
    _strip_tags,
)

CANONICAL = (FUNASR_RATE, 1, 2)  # 16 kHz mono S16LE - the only accepted format
_BPE = "chn_jpn_yue_eng_ko_spectok.bpe.model"


# --- helpers ---------------------------------------------------------------


class _StubModel:
    """Stand-in for ``SenseVoiceSmall``: records every call (warm-up included)
    and replays a scripted output."""

    def __init__(self, output="hello"):
        self.calls = []
        self._output = output

    def __call__(self, samples, **kwargs):
        self.calls.append((samples, kwargs))
        return [self._output]


def _stub_load(adapter, model):
    """Replace ``_load_model`` the way the real one behaves: publish the model
    on ``self._model`` (warm-up reads it from there) and return it."""

    async def _load():
        adapter._model = model
        return model

    return _load


async def _drive_session(adapter, config, chunks):
    events = []

    async def emit(event):
        events.append(event)

    async def audio():
        for chunk in chunks:
            yield chunk

    await adapter.run_session(config, audio(), emit)
    return events


def _pcm_seconds(seconds: float, fmt: AudioFormat = FUNASR_FORMAT) -> PcmChunk:
    return PcmChunk(data=b"\x00\x00" * int(seconds * fmt.sample_rate_hz), format=fmt)


def _staged_model(tmp_path, *, quantized: bool = False):
    """A ModelScope cache laid out the way ``dev/fetch_funasr_model.py`` leaves it."""
    snapshot = tmp_path / "models" / "botaruibo--SenseVoiceSmall-onnx" / "snapshots" / "abc123"
    snapshot.mkdir(parents=True)
    (snapshot / _BPE).write_bytes(b"")
    (snapshot / ("model_quant.onnx" if quantized else "model.onnx")).write_bytes(b"")
    return snapshot


# --- constructor validation -------------------------------------------------


def test_rejects_unsupported_language():
    with pytest.raises(ValueError, match="language must be one of"):
        FunasrAdapter(language="de")  # not in SenseVoice's lid_dict


def test_rejects_unknown_textnorm():
    with pytest.raises(ValueError, match="textnorm must be"):
        FunasrAdapter(textnorm="itn")  # the flag is woitn/withitn


def test_accepts_every_advertised_language():
    for language in FunasrAdapter().capabilities().languages:
        FunasrAdapter(language=language)  # must not raise


# --- capabilities + candidate ----------------------------------------------


def test_capabilities_describe_multilingual_punctuated_model():
    caps = FunasrAdapter().capabilities()
    assert caps.models == ("sensevoice-small",)
    assert caps.languages == ("auto", "zh", "yue", "ja", "ko")
    assert "en" not in caps.languages
    assert caps.punctuation is True  # FR-008: withitn punctuates and cases
    assert caps.translation is False
    assert caps.input_formats == (FUNASR_FORMAT,)


def test_capabilities_punctuation_follows_the_decoder_prompt():
    """Not a property of the weights: the same model decodes either way.

    Advertising a constant here would lie in whichever direction the flag was
    not set, and the client uses this to decide whether to post-process.
    """
    assert FunasrAdapter(textnorm="withitn").capabilities().punctuation is True
    assert FunasrAdapter(textnorm="woitn").capabilities().punctuation is False


def test_default_decoder_prompt_is_punctuated():
    """Committed text a user has to punctuate by hand is not finished text, and
    this is the only backend that can punctuate Chinese at all."""
    assert FunasrAdapter()._textnorm == "withitn"


def test_candidate_labels_engine_as_onnx_cpu():
    cand = FunasrAdapter().candidate
    assert cand.engine == "funasr-onnx-cpu"
    assert cand.model == "sensevoice-small"
    assert cand.streaming_strategy == "commit-on-finalize"


def test_candidate_model_is_leaf_of_explicit_dir():
    # Leaf name, not the full path - and a trailing slash must not blank it.
    assert FunasrAdapter("/models/SenseVoiceSmall-onnx").candidate.model == ("SenseVoiceSmall-onnx")
    assert FunasrAdapter("/models/SenseVoiceSmall-onnx/").candidate.model == (
        "SenseVoiceSmall-onnx"
    )


def test_adapter_is_batch_unless_asked_to_stream():
    assert FunasrAdapter().streaming is False
    assert FunasrAdapter(streaming=True).streaming is True
    assert FunasrAdapter(streaming=True).capabilities().streaming is True
    assert FunasrAdapter(streaming=True).candidate.streaming_strategy == "chunked-commit"


# --- tag stripping (FR-005, SC-006) ----------------------------------------


def test_strip_tags_removes_control_tags_and_trims():
    raw = "<|en|><|NEUTRAL|><|Speech|><|woitn|>hello world"
    assert _strip_tags(raw) == "hello world"


@pytest.mark.parametrize(
    ("heard", "text"),
    [
        # a spoken "comma" is written as the mark beside the pause's own
        ("Dear Sam,, thanks", "Dear Sam, thanks"),
        ("She said,,, no", "She said, no"),
        ("Wait... 1,000", "Wait... 1,000"),
    ],
)
def test_a_repeated_comma_is_one_comma(heard, text):
    assert _strip_tags(f"<|en|><|withitn|>{heard}") == text


def test_strip_tags_of_tag_only_output_is_empty():
    # Silence decodes to tags alone; nothing must survive to the wire.
    assert _strip_tags("<|nospeech|><|woitn|>  ") == ""
    assert _strip_tags("") == ""


# --- non-speech sounds ------------------------------------------------------


@pytest.mark.parametrize(
    ("raw", "confidence"),
    [
        ("<|nospeech|><|EMO_UNKNOWN|><|Speech|><|withitn|>Yeah.", 0.95),
        ("<|en|><|EMO_UNKNOWN|><|BGM|><|withitn|>I.", 0.55),
        ("<|zh|><|NEUTRAL|><|Applause|><|withitn|>我。", 0.95),
        ("<|en|><|EMO_UNKNOWN|><|Speech|><|withitn|>Yeah.", 0.41),
        ("<|zh|><|NEUTRAL|><|Speech|><|withitn|>我。", 0.52),
    ],
)
def test_a_decode_of_a_click_or_music_is_not_speech(raw, confidence):
    assert not _is_speech(raw, _strip_tags(raw), confidence)


@pytest.mark.parametrize(
    ("raw", "confidence"),
    [
        ("<|en|><|NEUTRAL|><|Speech|><|withitn|>Here.", 0.72),
        ("<|zh|><|NEUTRAL|><|Speech|><|withitn|>该大学。", 0.94),
        ("<|en|><|NEUTRAL|><|Speech|><|withitn|>go to the devil", 0.55),
        ("<|en|><|NEUTRAL|><|Speech|><|withitn|>Yeah.", None),
        # the start cue the microphone heard ahead of the words made SenseVoice
        # tag a whole sentence BGM, at the confidence of speech
        ("<|zh|><|NEUTRAL|><|BGM|><|withitn|>今天天气很好\uff0c我们一起去公园散步。", 0.96),
        ("<|zh|><|NEUTRAL|><|BGM|><|withitn|>今天天气很好\uff0c我们一起去公原散步。", 0.9187),
        ("<|en|><|NEUTRAL|><|Applause|><|withitn|>go to the devil", 0.88),
    ],
)
def test_speech_is_kept(raw, confidence):
    assert _is_speech(raw, _strip_tags(raw), confidence)


@pytest.mark.parametrize(
    ("raw", "confidence"),
    [
        ("<|en|><|NEUTRAL|><|BGM|><|withitn|>go to the devil", 0.55),
        ("<|en|><|NEUTRAL|><|BGM|><|withitn|>go to the devil", None),
        ("<|nospeech|><|NEUTRAL|><|Speech|><|withitn|>go to the devil", 0.97),
    ],
)
def test_an_audio_event_is_dropped_unless_the_model_is_sure_of_the_words(raw, confidence):
    assert not _is_speech(raw, _strip_tags(raw), confidence)


@pytest.mark.parametrize("raw", ["<|en|><|EMO_UNKNOWN|><|BGM|><|withitn|>I.", "<|nospeech|>Yeah."])
def test_the_streaming_decoder_returns_no_words_for_a_non_speech_decode(raw):
    adapter = FunasrAdapter()
    adapter._decode = lambda *_: (raw, 0.95)
    decode, _ = adapter._hypothesis_decoder((), "en", SimpleNamespace(hear=lambda _: None))
    assert decode(np.ones(1600, dtype=np.float32), 0.0).words == []


async def test_a_slow_decode_tagged_bgm_by_the_start_cue_still_types_the_sentence():
    """Run 49314571415, 49287850375: the CI guest was starved and the sentence
    came back empty. The decode took its time and read BGM at 0.96 for the
    cue ahead of the words; the sentence was thrown away for the tag."""
    said = "今天天气很好\uff0c我们一起去公园散步。"
    pcm = _positional_speech(6.0)
    adapter = FunasrAdapter(streaming=True)
    adapter._load_model = _stub_load(adapter, _StubModel())

    def slow(samples, keywords, language):
        time.sleep(0.05)
        return f"<|zh|><|NEUTRAL|><|BGM|><|withitn|>{said}", 0.96

    adapter._decode = slow
    events = await _drive_session(adapter, SessionConfig(language="zh"), _chunked(pcm, 0.1))

    assert [e.text for e in _finals(events, Disposition.COMMITTED)] == [said]
    assert events[-1].text == said


# --- model-dir discovery ----------------------------------------------------


def test_default_model_dir_finds_staged_snapshot(monkeypatch, tmp_path):
    snapshot = _staged_model(tmp_path)
    monkeypatch.setenv("MODELSCOPE_CACHE", str(tmp_path))
    assert _default_model_dir() == str(snapshot)


def test_default_model_dir_ignores_snapshot_without_tokenizer(monkeypatch, tmp_path):
    # A half-fetched snapshot must not be handed to SenseVoiceSmall.
    partial = tmp_path / "models" / "botaruibo--SenseVoiceSmall-onnx" / "snapshots" / "abc123"
    partial.mkdir(parents=True)
    monkeypatch.setenv("MODELSCOPE_CACHE", str(tmp_path))
    with pytest.raises(FileNotFoundError):
        _default_model_dir()


def test_default_model_dir_error_names_the_fetch_script(monkeypatch, tmp_path):
    """Nothing staged must read as an actionable message, not a bare ImportError
    from funasr_onnx's download fallback (never fetch at session time)."""
    monkeypatch.setenv("MODELSCOPE_CACHE", str(tmp_path))
    with pytest.raises(FileNotFoundError, match=r"dev/fetch_funasr_model.py"):
        _default_model_dir()


# --- load: quantization auto-detect (FR-016) --------------------------------


def _fake_funasr_onnx(monkeypatch):
    """Install a stub ``funasr_onnx`` module capturing SenseVoiceSmall kwargs."""
    captured = {}

    def _sense_voice_small(**kwargs):
        captured.update(kwargs)
        return _StubModel()

    module = types.ModuleType("funasr_onnx")
    module.SenseVoiceSmall = _sense_voice_small
    monkeypatch.setitem(sys.modules, "funasr_onnx", module)
    return captured


async def test_load_prefers_int8_export_when_present(monkeypatch, tmp_path):
    captured = _fake_funasr_onnx(monkeypatch)
    snapshot = _staged_model(tmp_path, quantized=True)
    await FunasrAdapter(str(snapshot))._load_model()
    assert captured["quantize"] is True
    assert captured["device_id"] == "-1"  # CPU inference
    # A small pool, not the machine's width: 0 would hand sizing to ORT (and
    # buy pinning), but measured 12% slower than 4 - T65.
    assert captured["intra_op_num_threads"] == 4


async def test_load_falls_back_to_fp32_export(monkeypatch, tmp_path):
    captured = _fake_funasr_onnx(monkeypatch)
    snapshot = _staged_model(tmp_path, quantized=False)
    await FunasrAdapter(str(snapshot))._load_model()
    assert captured["quantize"] is False


async def test_load_is_idempotent(monkeypatch, tmp_path):
    _fake_funasr_onnx(monkeypatch)
    adapter = FunasrAdapter(str(_staged_model(tmp_path)))
    assert await adapter._load_model() is await adapter._load_model()


async def test_load_of_missing_dir_raises_before_the_runtime_sees_it(monkeypatch):
    _fake_funasr_onnx(monkeypatch)
    with pytest.raises(FileNotFoundError, match="model dir not found"):
        await FunasrAdapter("/nonexistent/sensevoice")._load_model()


# --- idle-unload (T27) ------------------------------------------------------


async def test_unload_releases_session_and_is_idempotent():
    adapter = FunasrAdapter()
    adapter._model = _StubModel()
    await adapter.unload()
    assert adapter._model is None
    await adapter.unload()  # idempotent: must not raise
    assert adapter._model is None


# --- cold-load heartbeat + warm-up (FR-009) ---------------------------------


async def _collect_load(adapter):
    events = []

    async def emit(event):
        events.append(event)

    await adapter._load_model_with_heartbeat(emit)
    return events


async def test_heartbeat_ticks_during_slow_load(monkeypatch):
    monkeypatch.setattr(funasr_mod, "_LOAD_HEARTBEAT_SECONDS", 0.02)
    adapter = FunasrAdapter()
    model = _StubModel()

    async def slow_load():
        await asyncio.sleep(0.1)
        adapter._model = model
        return model

    monkeypatch.setattr(adapter, "_load_model", slow_load)
    events = await _collect_load(adapter)
    assert all(isinstance(e, TranscriptionProgress) for e in events)
    assert [e.phase for e in events[:-1]] == [PHASE_PREPARING] * (len(events) - 1)
    assert len(events) >= 4  # preparing + >=2 heartbeats + ready
    assert events[-1].phase == PHASE_READY


async def test_ready_is_emitted_only_after_warm_up():
    """The client gates on `ready`; announcing it before the warm-up inference
    would hand the first real utterance the graph-optimization bill."""
    adapter = FunasrAdapter()
    order = []

    class _Recording(_StubModel):
        def __call__(self, samples, **kwargs):
            order.append("warm-up")
            return super().__call__(samples, **kwargs)

    adapter._load_model = _stub_load(adapter, _Recording())

    async def emit(event):
        order.append(event.phase)

    await adapter._load_model_with_heartbeat(emit)
    assert order[-2:] == ["warm-up", PHASE_READY]


async def test_warm_up_feeds_six_seconds_of_float32_noise():
    adapter = FunasrAdapter()
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    await _collect_load(adapter)
    samples, _ = model.calls[0]
    assert samples.dtype == np.float32
    assert len(samples) == int(FUNASR_RATE * 6.0)
    assert samples.any()  # noise, not silence


async def test_warm_up_output_never_reaches_the_wire():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel(output="<|nospeech|>warm"))
    events = await _collect_load(adapter)
    assert all(isinstance(e, TranscriptionProgress) for e in events)


# --- audio-format rejection (property) --------------------------------------


@given(
    rate=st.integers(min_value=1, max_value=192_000),
    channels=st.integers(min_value=1, max_value=8),
    width=st.integers(min_value=1, max_value=4),
)
def test_rejects_any_noncanonical_format(rate, channels, width):
    assume((rate, channels, width) != CANONICAL)
    fmt = AudioFormat(sample_rate_hz=rate, channels=channels, sample_width_bytes=width)
    events = asyncio.run(_drive_session(FunasrAdapter(), SessionConfig(audio_format=fmt), []))
    assert len(events) == 1  # rejected before the model loads
    assert isinstance(events[0], TranscriptionError)
    assert events[0].code == "unsupported_audio_format"


async def test_canonical_format_is_accepted():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel())
    events = await _drive_session(adapter, SessionConfig(audio_format=FUNASR_FORMAT), [])
    assert not any(isinstance(e, TranscriptionError) for e in events)


# --- run_session finalisation -----------------------------------------------


async def test_buffered_audio_becomes_one_committed_final_then_done():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel(output="<|en|><|NEUTRAL|>hello world"))
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    finals = [e for e in events if isinstance(e, TranscriptionFinal)]
    assert [e.text for e in finals] == ["hello world"]  # tags stripped before the wire
    assert finals[0].disposition == Disposition.COMMITTED
    assert isinstance(events[-1], TranscriptionDone)
    assert events[-1].text == "hello world"


async def test_empty_audio_finalises_with_empty_done():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel())
    events = await _drive_session(adapter, SessionConfig(), [])
    assert isinstance(events[-1], TranscriptionDone)
    assert events[-1].text == ""
    assert not any(isinstance(e, TranscriptionFinal) for e in events)


async def test_tag_only_transcript_emits_no_final():
    """Silence decodes to control tags alone. An empty final is not harmless:
    the harness counts it as a committed segment and dates time_to_first_final
    from it, so a silent clip would report a bogus TTFF."""
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel(output="<|nospeech|><|woitn|>"))
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    assert not any(isinstance(e, TranscriptionFinal) for e in events)
    assert events[-1].text == ""


async def test_progress_ticks_once_per_second_of_buffered_audio():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel())
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(1.0) for _ in range(3)])
    transcribing = [
        e for e in events if isinstance(e, TranscriptionProgress) and e.phase == PHASE_TRANSCRIBING
    ]
    assert len(transcribing) == 3


async def test_decode_failure_surfaces_as_error_event():
    class _Boom(_StubModel):
        def __call__(self, samples, **kwargs):
            if self.calls:  # let the warm-up through; fail the real decode
                raise RuntimeError("bad graph")
            return super().__call__(samples, **kwargs)

    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _Boom())
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    assert isinstance(events[-1], TranscriptionError)
    assert events[-1].code == "inference_failed"
    assert "RuntimeError: bad graph" in events[-1].message


# --- decode: waveform + kwargs contract -------------------------------------


async def test_decode_passes_language_and_textnorm_through():
    adapter = FunasrAdapter(language="ja", textnorm="woitn")
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    _, kwargs = model.calls[-1]
    assert kwargs == {"language": "ja", "textnorm": "woitn"}


@pytest.mark.parametrize(
    ("spoken", "told"),
    [
        ("zh-Hans", "zh"),
        ("zh_CN", "zh"),
        ("yue", "yue"),
        ("ja_JP", "ja"),
        ("fr", "auto"),
        (None, "auto"),
    ],
)
async def test_the_sessions_spoken_language_is_what_sensevoice_is_told(spoken, told):
    adapter = FunasrAdapter()
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    await _drive_session(adapter, SessionConfig(language=spoken), [_pcm_seconds(0.1)])
    assert model.calls[-1][1]["language"] == told


async def test_a_language_set_on_the_adapter_wins_over_the_sessions():
    adapter = FunasrAdapter(language="ja")
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    await _drive_session(adapter, SessionConfig(language="zh"), [_pcm_seconds(0.1)])
    assert model.calls[-1][1]["language"] == "ja"


def test_english_is_not_a_language_to_pin():
    with pytest.raises(ValueError, match="language must be one of"):
        FunasrAdapter(language="en")


async def test_an_english_session_is_left_to_detect_the_language():
    adapter = FunasrAdapter()
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    await _drive_session(adapter, SessionConfig(language="en"), [_pcm_seconds(0.1)])
    assert model.calls[-1][1]["language"] == "auto"


async def test_chinese_speech_keeps_the_english_words_in_it():
    """What Chinese speakers say with English words in it stays one Chinese
    session: told zh, SenseVoice's own text, English words included, is typed."""
    said = "我们明天开个 meeting 然后 review 一下 code。"
    pcm = _positional_speech(6.0)
    adapter = FunasrAdapter(streaming=True)
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    adapter._decode = lambda *_: (f"<|zh|><|NEUTRAL|><|Speech|><|withitn|>{said}", 0.96)
    events = await _drive_session(adapter, SessionConfig(language="zh"), _chunked(pcm, 0.1))
    assert [e.text for e in _finals(events, Disposition.COMMITTED)] == [said]


async def test_decode_receives_normalised_float32_samples():
    # SenseVoice expects normalised mono float32; verify the s16le conversion.
    adapter = FunasrAdapter()
    model = _StubModel()
    adapter._load_model = _stub_load(adapter, model)
    pcm = array.array("h", [0, 32767, -32768, 16384]).tobytes()
    await _drive_session(adapter, SessionConfig(), [PcmChunk(data=pcm, format=FUNASR_FORMAT)])
    samples, _ = model.calls[-1]
    assert samples.dtype == np.float32
    assert samples[0] == 0.0
    assert abs(samples[1] - 32767 / 32768.0) < 1e-6
    assert samples[2] == -1.0  # -32768/32768
    assert abs(samples[3] - 0.5) < 1e-6


# --- bounded batch over long input (audio review A5) ------------------------

_RATE = FUNASR_RATE


def _positional_speech(seconds: float, pauses=()) -> np.ndarray:
    """Loud PCM that encodes its own position: magnitude 8000 + index // 1600
    with alternating sign, so a decode input can tell where it starts.
    ``pauses`` are (start, seconds) spans of digital silence on tenths."""
    idx = np.arange(round(seconds * _RATE))
    pcm = (np.where(idx % 2, -1, 1) * (8000 + idx // 1600)).astype(np.int16)
    for start, length in pauses:
        pcm[round(start * _RATE) : round((start + length) * _RATE)] = 0
    return pcm


def _chunked(pcm: np.ndarray, chunk_seconds: float = 1.0) -> list[PcmChunk]:
    step = round(chunk_seconds * _RATE)
    return [
        PcmChunk(data=pcm[i : i + step].tobytes(), format=FUNASR_FORMAT)
        for i in range(0, len(pcm), step)
    ]


def _written(words: list[str]) -> str:
    """Words as SenseVoice writes them: spaces only between spaced words."""
    text = ""
    for word in words:
        if text and text[-1].isascii() and word[0].isascii():
            text += " "
        text += word
    return text


class _PositionalSenseVoice(_StubModel):
    """Hears one word per whole second T whose onset T + 0.1 lies in its
    input, rendered by ``say``; returns SenseVoice's tag prefix."""

    def __init__(self, pcm, say=lambda t: f"w{t}"):
        super().__init__()
        self._pcm = pcm
        self._say = say
        self.inputs: list[tuple[int, int]] = []

    def __call__(self, samples, **kwargs):
        self.calls.append((samples, kwargs))
        if len(self.calls) == 1:
            return ["<|nospeech|>"]  # warm-up
        values = np.round(samples * 32768).astype(np.int64)
        k = int(np.flatnonzero(values)[0])
        tenth = abs(int(values[k])) - 8000
        run = int(np.argmax(np.abs(values[k:]) != abs(int(values[k])))) or len(values) - k
        first = (tenth + 1) * 1600 - run - k
        self.inputs.append((first, len(samples)))
        start, end = first / _RATE, (first + len(samples)) / _RATE
        words = [
            self._say(t)
            for t in range(int(start), int(end) + 1)
            if start <= t + 0.1 < end and self._pcm[round((t + 0.1) * _RATE)]
        ]
        return ["<|en|><|NEUTRAL|><|Speech|><|withitn|>" + _written(words)]


async def _positional_session(seconds: float, *, pauses=(), **say):
    pcm = _positional_speech(seconds, pauses)
    model = _PositionalSenseVoice(pcm, **say)
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, model)
    events = await _drive_session(adapter, SessionConfig(), _chunked(pcm, 0.1))
    return model, events


@pytest.mark.parametrize("seconds", [130.0, 250.0])
async def test_long_audio_decodes_in_bounded_regions_into_one_final(seconds):
    model, events = await _positional_session(seconds)

    assert max(n for _, n in model.inputs) <= 65 * _RATE
    finals = [e for e in events if isinstance(e, TranscriptionFinal)]
    expected = " ".join(f"w{t}" for t in range(int(seconds)))
    assert [f.text for f in finals] == [expected]
    assert events[-1] == TranscriptionDone(text=expected, language="en")
    assert [e for e in events if isinstance(e, (TranscriptionDone, TranscriptionError))] == [
        events[-1]
    ]
    assert events.index(finals[0]) == len(events) - 2


async def test_regions_of_unspaced_script_join_without_a_space():
    def say(t: int) -> str:
        return "".join(chr(0x4E00 + 3 * t + k) for k in range(3))

    model, events = await _positional_session(130.0, say=say)

    assert len(model.inputs) == 3
    assert events[-1].text == "".join(say(t) for t in range(130))


async def test_a_forced_cut_through_dense_unspaced_speech_commits_each_character_once():
    def say(t: int) -> str:
        chars = [chr(0x4E00 + 8 * t + k) for k in range(7)]
        return "".join(chars[:3]) + "。" + "".join(chars[3:])

    model, events = await _positional_session(130.0, say=say)

    assert len(model.inputs) == 3
    assert events[-1].text == "".join(say(t) for t in range(130))


async def test_long_silence_stays_bounded_and_commits_nothing():
    model = _StubModel(output="<|nospeech|><|withitn|>")
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, model)
    events = await _drive_session(
        adapter, SessionConfig(), _chunked(np.zeros(200 * _RATE, np.int16))
    )

    assert max(len(samples) for samples, _ in model.calls) <= 65 * _RATE
    assert not any(isinstance(e, TranscriptionFinal) for e in events)
    assert events[-1] == TranscriptionDone(text="")


_PAUSES = ((31.0, 1.0), (63.0, 1.0))


def _spoken(seconds, pauses, say):
    silent = {t for start, length in pauses for t in range(int(start), int(start + length))}
    return [say(t) for t in range(int(seconds)) if t not in silent]


async def test_regions_split_at_pauses_join_with_one_space():
    model, events = await _positional_session(70.0, pauses=_PAUSES)

    assert [first for first, _ in model.inputs][1:] == [
        first + n for first, n in model.inputs[:-1]
    ], "pause cuts carry no overlap"
    assert len(model.inputs) == 3
    assert events[-1].text == " ".join(_spoken(70.0, _PAUSES, lambda t: f"w{t}"))


@pytest.mark.parametrize(
    "say",
    [
        pytest.param(lambda t: chr(0x4E00 + t), id="unspaced"),
        pytest.param(lambda t: chr(0x4E00 + t) if t < 32 else f"w{t}", id="unspaced-then-spaced"),
        pytest.param(lambda t: f"w{t}" if t < 64 else chr(0x4E00 + t), id="spaced-then-unspaced"),
        pytest.param(lambda t: f"w{t}{chr(0x4E00 + t)}", id="ends-unspaced"),
        pytest.param(lambda t: f"{chr(0x4E00 + t)}w{t}", id="starts-unspaced"),
    ],
)
async def test_regions_split_at_pauses_join_without_a_space_beside_unspaced_text(say):
    model, events = await _positional_session(70.0, pauses=_PAUSES, say=say)

    assert len(model.inputs) == 3
    assert events[-1].text == _written(_spoken(70.0, _PAUSES, say))


# --- streaming (chunked commit) ---------------------------------------------


async def _streamed_session(seconds: float, *, pauses=(), arm=5.0, **say):
    pcm = _positional_speech(seconds, pauses)
    model = _PositionalSenseVoice(pcm, **say)
    adapter = FunasrAdapter(streaming=True, stream_arm_s=arm)
    adapter._load_model = _stub_load(adapter, model)
    events = await _drive_session(adapter, SessionConfig(), _chunked(pcm, 0.1))
    return model, events


def _finals(events, disposition):
    return [e for e in events if isinstance(e, TranscriptionFinal) and e.disposition == disposition]


async def test_streaming_shows_unstable_text_while_audio_still_arrives():
    _, events = await _streamed_session(20.0, say=lambda t: chr(0x4E00 + t))

    unstable = _finals(events, Disposition.UNSTABLE)
    assert unstable
    assert all(e.segment_index is None for e in unstable)
    assert unstable[0].text == chr(0x4E00)  # the first second, not the whole clip
    assert len(unstable[-1].text) > len(unstable[0].text)
    first_text = next(i for i, e in enumerate(events) if isinstance(e, TranscriptionFinal))
    assert events[first_text].disposition == Disposition.UNSTABLE


_STREAM_PAUSES = ((7.0, 1.0), (15.0, 1.0))


@pytest.mark.parametrize(
    "say",
    [
        pytest.param(lambda t: f"w{t}", id="spaced"),
        pytest.param(lambda t: chr(0x4E00 + t), id="unspaced"),
    ],
)
async def test_streamed_commits_are_the_batch_transcript(say):
    pcm = _positional_speech(24.0, _STREAM_PAUSES)
    batch = FunasrAdapter()
    batch._load_model = _stub_load(batch, _PositionalSenseVoice(pcm, say=say))
    expected = (await _drive_session(batch, SessionConfig(), _chunked(pcm, 0.1)))[-1].text

    _, events = await _streamed_session(24.0, pauses=_STREAM_PAUSES, say=say)

    committed = _finals(events, Disposition.COMMITTED)
    assert [e.segment_index for e in committed] == [0, 1, 2]
    assert "".join(e.text for e in committed) == expected
    assert events[-1] == TranscriptionDone(text=expected, language="en")
    assert expected == _written(_spoken(24.0, _STREAM_PAUSES, say))


async def test_a_session_nobody_watches_is_batch_on_a_streaming_server():
    pcm = _positional_speech(24.0, _STREAM_PAUSES)
    texts = []
    for streaming, config in (
        (False, SessionConfig()),
        (True, SessionConfig(commit="end")),
    ):
        adapter = FunasrAdapter(streaming=streaming)
        adapter._load_model = _stub_load(adapter, _PositionalSenseVoice(pcm, say=lambda t: f"w{t}"))
        events = await _drive_session(adapter, config, _chunked(pcm, 0.1))
        assert not _finals(events, Disposition.UNSTABLE)
        assert len(_finals(events, Disposition.COMMITTED)) == 1
        texts.append(events[-1].text)
    assert texts[0] == texts[1]


async def test_a_session_that_wants_its_text_early_is_cut_short():
    """Captions: a speaker who never pauses, or music under the words, left
    nothing to save or read aloud until the cut at 60 s."""
    pcm = _positional_speech(40.0)

    async def first_commit_at(commit):
        adapter = FunasrAdapter(streaming=True, stream_partial_cadence_s=0)
        adapter._load_model = _stub_load(adapter, _PositionalSenseVoice(pcm))
        heard = 0
        at: list[int] = []

        async def audio():
            nonlocal heard
            for chunk in _chunked(pcm, 0.1):
                heard += 1
                yield chunk

        async def emit(event):
            if isinstance(event, TranscriptionFinal) and event.disposition == Disposition.COMMITTED:
                at.append(heard)

        await adapter.run_session(SessionConfig(commit=commit), audio(), emit)
        return at[0]

    assert await first_commit_at(None) > 300, "a dictation waits for its cut"
    assert await first_commit_at("early") <= 55, "within 5 s"


async def test_a_pause_inside_the_arm_point_commits_nothing_early():
    _, events = await _streamed_session(10.0, pauses=((2.0, 1.0),), arm=30.0)

    committed = _finals(events, Disposition.COMMITTED)
    assert len(committed) == 1  # only the end of the audio resolves the tail
    assert events[-1].text == committed[0].text


async def test_streaming_decodes_no_silence_and_hands_the_model_only_the_speech():
    """SenseVoice writes "I." for silence; the window it is shown must hold
    speech or it is not shown at all."""
    pcm = np.concatenate(
        [
            np.zeros(3 * _RATE, np.int16),
            _positional_speech(2.0)[: 2 * _RATE],
            np.zeros(_RATE, np.int16),
        ]
    )
    model = _StubModel(output="<|en|>I.")
    adapter = FunasrAdapter(streaming=True)
    adapter._load_model = _stub_load(adapter, model)
    events = await _drive_session(adapter, SessionConfig(), _chunked(pcm, 0.1))

    _warm_up, *decodes = model.calls
    assert decodes
    assert all(0 < len(samples) <= 2.5 * _RATE for samples, _ in decodes)
    assert all(np.abs(samples).max() > 0 for samples, _ in decodes)
    first = next(e for e in events if isinstance(e, TranscriptionFinal))
    assert first.text == "I."  # the speech span decodes
    silent_adapter = FunasrAdapter(streaming=True)
    silent = _StubModel(output="<|en|>I.")
    silent_adapter._load_model = _stub_load(silent_adapter, silent)
    events = await _drive_session(
        silent_adapter, SessionConfig(), _chunked(np.zeros(6 * _RATE, np.int16), 0.1)
    )
    assert len(silent.calls) == 1  # the warm-up
    assert not any(isinstance(e, TranscriptionFinal) for e in events)
    assert events[-1] == TranscriptionDone(text="")


def _noise(seconds: float, rms: float, seed: int = 0) -> np.ndarray:
    """Float noise of the given RMS: quiet speech, room tone or dither."""
    rng = np.random.default_rng(seed)
    return (rng.standard_normal(round(seconds * _RATE)) * rms).astype(np.float32)


@pytest.mark.parametrize("rms", [0.0012, 0.003, 0.05])
def test_the_speech_span_finds_speech_at_any_recording_level(rms):
    """FLEURS English is recorded at a peak RMS of 0.002-0.004 (-50 dBFS): a
    fixed floor above that read five of ten clips as silence."""
    quiet = _noise(2.0, 0.0001)
    samples = np.concatenate([quiet, _noise(3.0, rms, seed=1), quiet])

    span = funasr_mod._speech_span(samples)

    assert 3.0 * _RATE <= len(span) <= 3.8 * _RATE


@pytest.mark.parametrize("rms", [0.0, 0.0001, 0.0003])
def test_the_speech_span_of_digital_silence_or_dither_is_empty(rms):
    assert len(funasr_mod._speech_span(_noise(4.0, rms))) == 0


def _span_seconds(*parts: tuple[float, float]) -> float:
    """The speech span of consecutive stretches of (seconds, RMS) noise."""
    samples = np.concatenate([_noise(sec, rms, seed=i) for i, (sec, rms) in enumerate(parts)])
    return len(funasr_mod._speech_span(samples)) / _RATE


def test_the_speech_span_keeps_a_margin_of_ten_frames_each_side_of_the_speech():
    # 0.5 s is 25 frames of 320 samples; 10 more each side: 45 frames, 0.9 s.
    assert _span_seconds((2.0, 0.0001), (0.5, 0.1), (2.0, 0.0001)) == pytest.approx(0.9)


def test_the_speech_span_has_a_margin_only_where_there_is_room_for_one():
    assert _span_seconds((0.5, 0.1), (2.0, 0.0001)) == pytest.approx(0.7)
    assert _span_seconds((2.0, 0.0001), (0.5, 0.1)) == pytest.approx(0.7)


def test_a_clip_shorter_than_one_frame_has_no_speech_span():
    assert len(funasr_mod._speech_span(np.ones(100, np.float32))) == 0
    assert len(funasr_mod._speech_span(np.zeros(0, np.float32))) == 0


@pytest.mark.parametrize(("rms", "seconds"), [(0.00045, 0.0), (0.00055, 2.0), (0.00075, 2.0)])
def test_the_speech_span_floor_sits_between_dither_and_quiet_speech(rms, seconds):
    assert _span_seconds((2.0, rms)) == pytest.approx(seconds)


def test_words_much_quieter_than_the_loudest_are_not_speech_at_the_edges():
    # A tenth of the loudest frames' level (0.2) is the bar: 0.015 is under it.
    assert _span_seconds((1.0, 0.015), (1.0, 0.2), (1.0, 0.015)) == pytest.approx(1.4)


def test_words_above_a_tenth_of_the_loudest_are_speech():
    span = _span_seconds((1.0, 0.0001), (1.0, 0.05), (1.0, 0.2), (1.0, 0.0001))
    assert span == pytest.approx(2.4)


def test_the_bar_is_set_by_the_loud_frames_not_the_typical_one():
    # Half the frames are louder than 0.05, so the median would set a bar
    # (0.005) that 0.015 clears; the ninetieth percentile's (0.02) it does not.
    span = _span_seconds((1.0, 0.015), (1.0, 0.0001), (1.0, 0.05), (2.0, 0.2))
    assert span == pytest.approx(3.2)


async def test_streaming_decodes_speech_recorded_quietly():
    pcm = np.concatenate([np.zeros(_RATE, np.int16), _noise(3.0, 0.0015) * 32768, np.zeros(_RATE)])
    model = _StubModel(output="<|en|>Hello there.")
    adapter = FunasrAdapter(streaming=True)
    adapter._load_model = _stub_load(adapter, model)

    events = await _drive_session(
        adapter, SessionConfig(), _chunked(np.round(pcm).astype(np.int16), 0.1)
    )

    assert events[-1].text == "Hello there."


# --- keywords ----------------------------------------------------------------

_PIECES = [
    "<blank>", "<unk>", "<|zh|>", "生", "耕", "申", "根", "签", "▁returned", "▁Kalico", ".",
    "▁Ka", "li", "co", "ko", "▁Ca",
]  # fmt: skip
_WORDS = {"Kaliko": ["▁Ka", "li", "ko"]}


class _Sp:
    def id_to_piece(self, i):
        return _PIECES[i]

    def unk_id(self):
        return 1

    def encode(self, text):
        if text in _WORDS:
            return [_PIECES.index(p) for p in _WORDS[text]]
        return [_PIECES.index(ch) if ch in _PIECES else 1 for ch in text]


class _CtcStub(_StubModel):
    """A SenseVoice stand-in exposing the steps ``__call__`` takes, decoding
    a scripted frame-by-frame probability table."""

    blank_id = 0

    def __init__(self, columns):
        super().__init__(output="unused")
        lp = np.full((len(columns), len(_PIECES)), 1e-6)
        for t, col in enumerate(columns):
            for piece, p in col.items():
                lp[t, _PIECES.index(piece)] = p
            lp[t, 0] = max(1e-6, 1 - sum(col.values()))
        self._logits = np.log(lp / lp.sum(1, keepdims=True))[None].astype(np.float32)
        self.tokenizer = SimpleNamespace(
            sp=_Sp(), decode=lambda ids: "".join(_PIECES[i] for i in ids).replace("▁", " ")
        )

    def read_tags(self, language, textnorm):
        return [0], [14]

    def load_data(self, samples, fs=None):
        return [samples]

    def extract_feat(self, waveforms):
        return np.zeros((1, 1, 1), np.float32), np.array([1])

    def infer(self, feats, feats_len, language, textnorm):
        return self._logits, np.array([self._logits.shape[1]])


async def _keyword_session(model, keywords):
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, model)
    config = SessionConfig(audio_format=FUNASR_FORMAT, keywords=keywords)
    events = await _drive_session(adapter, config, [_pcm_seconds(0.5)])
    return events[-1]


def test_funasr_advertises_keywords():
    assert FunasrAdapter().capabilities().keywords is True


async def test_a_han_keyword_the_audio_supports_replaces_its_homophone():
    model = _CtcStub(
        [{"<|zh|>": 0.9}, {"生": 0.6, "申": 0.3}, {}, {"耕": 0.6, "根": 0.3}, {"签": 0.9}]
    )
    done = await _keyword_session(model, ("申根",))
    assert done.text == "申根签"


async def test_an_unsure_latin_near_miss_takes_the_keyword():
    model = _CtcStub([{"▁returned": 0.9}, {}, {"▁Kalico": 0.45, "生": 0.3}, {".": 0.9}])
    done = await _keyword_session(model, ("Kaliko",))
    assert done.text == "returned Kaliko."


async def test_uncorrected_output_is_the_library_text():
    model = _CtcStub([{"<|zh|>": 0.9}, {"签": 0.9}])
    done = await _keyword_session(model, ("申根",))
    assert done.text == "签"


async def test_a_latin_miss_too_far_for_the_text_rule_is_scored_against_the_audio():
    # "Calico" is two edits from "Kaliko": only the audio can reach it.
    model = _CtcStub(
        [
            {"▁returned": 0.9},
            {},
            {"▁Ca": 0.6, "▁Ka": 0.35},
            {"li": 0.9},
            {"co": 0.6, "ko": 0.35},
            {".": 0.9},
        ]
    )
    done = await _keyword_session(model, ("Kaliko",))
    assert done.text == "returned Kaliko."


async def test_the_language_tag_it_wrote_rides_the_final_and_done():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel(output="<|ko|><|NEUTRAL|>안녕하세요"))
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    final = next(e for e in events if isinstance(e, TranscriptionFinal))
    assert (final.language, events[-1].language) == ("ko", "ko")


async def test_a_transcript_without_a_tag_reports_no_language():
    adapter = FunasrAdapter()
    adapter._load_model = _stub_load(adapter, _StubModel(output="hello world"))
    events = await _drive_session(adapter, SessionConfig(), [_pcm_seconds(0.1)])
    assert events[-1].language is None
