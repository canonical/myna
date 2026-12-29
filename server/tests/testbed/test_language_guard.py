"""The language guard: when a session says a language cannot be followed."""

import asyncio
import threading
import types

import numpy as np
import pytest
from testbed.test_parakeet import _FakeParakeetModel

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import Disposition, TranscriptionFinal
from myna.testbed.language_guard import GuardRest, LanguageGuard, log_mel, undecided, verdict
from myna.testbed.language_probe import FILE, LanguageProbe
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def test_log_mel_has_as_many_frames_as_the_encoder_takes():
    filters = np.ones((80, 201), dtype=np.float32)
    window = np.random.default_rng(0).standard_normal(48_000).astype(np.float32)
    assert log_mel(window, filters).shape == (1, 80, 3000)
    short = log_mel(window, filters, 1000)
    assert short.shape == (1, 80, 1000)
    assert np.allclose(short, log_mel(window, filters)[:, :, :1000])


def test_the_detector_feeds_the_encoder_as_many_frames_as_it_declares(tmp_path, monkeypatch):
    import json
    import sys

    from myna.testbed.language_guard import whisper_detector

    seen = []

    class Session:
        def __init__(self, path, options):
            self.encoder = path.endswith("encoder.int8.onnx")

        def get_inputs(self):
            return [types.SimpleNamespace(shape=[1, 80, 1000])]

        def run(self, _outputs, feeds):
            if self.encoder:
                seen.append(feeds["mel"].shape)
                return [np.zeros((1, 500, 512), dtype=np.float32)]
            return [np.array([[0.0, 3.0]], dtype=np.float32)]

    class Options:
        def add_session_config_entry(self, *_):
            pass

    fake = types.SimpleNamespace(InferenceSession=Session, SessionOptions=Options)
    monkeypatch.setitem(sys.modules, "onnxruntime", fake)
    np.save(tmp_path / "mel-filters.npy", np.ones((80, 201), dtype=np.float32))
    (tmp_path / "languages.json").write_text(json.dumps(["en", "ko"]), encoding="utf-8")
    language, _ = whisper_detector(str(tmp_path))(np.zeros(48_000, dtype=np.float32))
    assert seen == [(1, 80, 1000)]
    assert language == "ko"


def test_two_agreeing_confident_windows_outside_parakeet_flag_the_language():
    assert verdict(("ko", 0.93), ("ko", 0.81)) == "ko"


def test_a_korean_dictation_under_load_that_scored_0_748_and_0_988_is_flagged():
    assert verdict(("ko", 0.748), ("ko", 0.988)) == "ko"
    assert verdict(("ko", 0.988), ("ko", 0.748)) == "ko"


@pytest.mark.parametrize(
    ("first", "second"),
    [
        (("tr", 0.92), ("tr", 0.63)),  # a Lithuanian clip, measured
        (("ar", 0.99), ("ar", 0.64)),  # a Maltese clip, measured
        (("fr", 0.99), ("fr", 0.99)),
        (("pt", 0.75), ("pt", 0.99)),
    ],
)
def test_the_lower_floor_flags_no_speech_measured_in_parakeets_languages(first, second):
    assert verdict(first, second) is None


@pytest.mark.parametrize(
    ("first", "second"),
    [
        (("ko", 0.93), ("ja", 0.95)),  # they disagree
        (("ko", 0.93), ("ko", 0.69)),  # one is unsure
        (("ko", 0.79), ("ko", 0.75)),  # neither is confident
        (("en", 0.99), ("en", 0.99)),  # Parakeet follows it
        (("mt", 0.99), ("mt", 0.99)),  # so does Maltese
    ],
)
def test_anything_less_flags_nothing(first, second):
    assert verdict(first, second) is None


@pytest.mark.parametrize(
    ("first", "second", "expected"),
    [
        (("ko", 0.68), ("ko", 0.99), True),  # a dictation that scored 0.68 and 0.99, measured
        (("ko", 0.99), ("ko", 0.55), True),
        (("ko", 0.93), ("ko", 0.81), False),  # settled by verdict
        (("ko", 0.99), ("ko", 0.45), False),  # one is not sure at all
        (("ko", 0.68), ("ko", 0.75), False),  # neither is sure
        (("ko", 0.68), ("ja", 0.99), False),  # they disagree
        (("en", 0.68), ("en", 0.99), False),  # Parakeet follows it
    ],
)
def test_a_third_window_is_heard_only_when_a_sure_window_has_a_doubtful_partner(
    first, second, expected
):
    assert undecided(first, second) is expected


def scripted(*answers):
    seen = []

    def detect(window):
        seen.append(len(window))
        return answers[len(seen) - 1]

    return detect, seen


@pytest.mark.asyncio
async def test_a_third_window_decides_two_that_agree_but_one_is_doubtful():
    detect, seen = scripted(("ko", 0.68), ("ko", 0.99), ("ko", 0.9))
    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(bytes(2 * 16_000 * 2), tone(8.0))):
        pass
    assert await guard.settled() == "ko"
    assert seen == [48_000] * 3


@pytest.mark.asyncio
@pytest.mark.parametrize("third", [("ko", 0.6), ("en", 0.95), ("ja", 0.95)])
async def test_a_third_window_that_does_not_confirm_flags_nothing(third):
    detect, seen = scripted(("ko", 0.68), ("ko", 0.99), third)
    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(bytes(2 * 16_000 * 2), tone(8.0))):
        pass
    assert await guard.settled() is None
    assert len(seen) == 3


@pytest.mark.asyncio
async def test_the_third_window_sits_across_the_seam_of_the_first_two():
    windows = []

    def detect(window):
        windows.append(window.copy())
        return ("ko", 0.68) if len(windows) == 1 else ("ko", 0.99)

    guard = LanguageGuard(detect)
    pcm = np.concatenate([np.full(24_000, 0.1), np.full(24_000, 0.2), np.full(48_000, 0.3)])
    chunks = (pcm * 32768).astype("<i2").tobytes()
    async for _ in guard.watch(audio_of(chunks)):
        pass
    await guard.settled()
    assert len(windows) == 3
    third = windows[2]
    assert np.allclose(third[:24_000], 0.2, atol=1e-3)
    assert np.allclose(third[24_000:], 0.3, atol=1e-3)


@pytest.mark.asyncio
async def test_a_sure_pair_needs_no_third_window():
    detect, seen = scripted(("ko", 0.9), ("ko", 0.95))
    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(bytes(2 * 16_000 * 2), tone(8.0))):
        pass
    assert await guard.settled() == "ko"
    assert len(seen) == 2


def tone(seconds: float, loud: float = 0.2) -> bytes:
    t = np.arange(int(seconds * 16_000)) / 16_000
    return (np.sin(2 * np.pi * 220 * t) * loud * 32767).astype("<i2").tobytes()


async def audio_of(*parts: bytes):
    for part in parts:
        for i in range(0, len(part), 16_000):
            yield PcmChunk(data=part[i : i + 16_000], format=FORMAT)


async def run(adapter, *parts: bytes, language="en", **config):
    events = []

    async def emit(e):
        events.append(e)

    cfg = SessionConfig(audio_format=FORMAT, language=language, **config)
    await adapter.run_session(cfg, audio_of(*parts), emit)
    return events


def texts(events):
    return [
        e.text
        for e in events
        if isinstance(e, TranscriptionFinal) and e.disposition == Disposition.COMMITTED
    ]


@pytest.mark.asyncio
async def test_the_windows_count_from_the_first_speech_not_from_the_start():
    seen = []

    def detect(window):
        seen.append(len(window))
        return "ko", 0.9

    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(bytes(2 * 16_000 * 2), tone(6.5))):
        pass
    assert await guard.settled() == "ko"
    assert seen == [48_000, 48_000]
    assert guard.marker == "[Korean speech]"


@pytest.mark.asyncio
async def test_audio_that_arrives_ahead_of_the_clock_goes_to_the_wide_detector():
    used = []

    def calm(window):
        used.append("calm")
        return "en", 0.99

    def wide(window):
        used.append("wide")
        return "en", 0.99

    guard = LanguageGuard(calm, burst_detect=wide)
    async for _ in guard.watch(audio_of(tone(8))):
        pass
    await guard.settled()
    assert used == ["wide"]


@pytest.mark.asyncio
async def test_audio_spoken_in_real_time_goes_to_the_calm_detector(monkeypatch):
    used = []
    now = [0.0]
    monkeypatch.setattr("myna.testbed.language_guard.time.monotonic", lambda: now[0])

    def calm(window):
        used.append("calm")
        return "en", 0.99

    def wide(window):
        used.append("wide")
        return "en", 0.99

    guard = LanguageGuard(calm, burst_detect=wide)
    pcm = tone(8)
    for i in range(0, len(pcm), 3200):
        now[0] += 0.1
        guard.feed(pcm[i : i + 3200])
    await guard.settled()
    assert used == ["calm"]


@pytest.mark.asyncio
async def test_a_first_window_in_a_supported_language_needs_no_second():
    seen = []

    def detect(window):
        seen.append(len(window))
        return "en", 0.99

    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(tone(8))):
        pass
    assert await guard.settled() is None
    assert seen == [48_000]


@pytest.mark.asyncio
async def test_a_stream_that_does_not_settle_ends_while_the_detector_still_works():
    import threading

    release = threading.Event()

    def detect(window):
        release.wait(10)
        return "ko", 0.9

    guard = LanguageGuard(detect)
    async for _ in guard.watch(audio_of(tone(8)), settle=False):
        pass
    assert guard.language is None
    release.set()
    assert await guard.settled() == "ko"


@pytest.mark.asyncio
async def test_a_file_in_a_language_it_cannot_follow_says_so_not_nonsense():
    adapter = ParakeetAdapter(streaming=False, language_detector=lambda w: ("ko", 0.95))
    adapter._model = _FakeParakeetModel("invented english words")
    events = await run(adapter, tone(8.0), commit="end")
    assert texts(events) == ["[Korean speech]"]
    assert events[-1].text == "[Korean speech]"


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_a_dictation_types_nothing_and_says_why(streaming):
    adapter = ParakeetAdapter(streaming=streaming, language_detector=lambda w: ("ko", 0.95))
    adapter._model = _FakeParakeetModel("invented english words")
    events = await run(adapter, tone(8.0))
    assert texts(events) == []
    assert events[-1].text == ""
    warnings = [e for e in events if getattr(e, "warning", None)]
    assert [w.warning_args for w in warnings] == [{"language": "ko"}]
    assert [(w.warning_code, w.warning) for w in warnings] == [
        (
            "unsupported_language",
            "Parakeet cannot follow Korean. Choose Whisper for it in Myna Settings.",
        )
    ]


@pytest.mark.asyncio
async def test_a_supported_language_is_transcribed_as_before():
    adapter = ParakeetAdapter(streaming=False, language_detector=lambda w: ("de", 0.99))
    adapter._model = _FakeParakeetModel("guten tag")
    assert texts(await run(adapter, tone(8.0))) == ["guten tag"]


@pytest.mark.asyncio
async def test_a_detector_that_fails_never_stops_the_dictation():
    def broken(window):
        raise RuntimeError("no model")

    adapter = ParakeetAdapter(streaming=False, language_detector=broken)
    adapter._model = _FakeParakeetModel("hello there")
    assert texts(await run(adapter, tone(8.0))) == ["hello there"]


@pytest.mark.asyncio
async def test_without_a_detector_nothing_listens():
    adapter = ParakeetAdapter(streaming=False)
    adapter._model = _FakeParakeetModel("hello there")
    assert texts(await run(adapter, tone(8.0))) == ["hello there"]


@pytest.mark.asyncio
async def test_captions_commit_the_marker_once_after_the_verdict():
    adapter = ParakeetAdapter(
        streaming=True, language_detector=lambda w: ("ja", 0.97), stream_partial_cadence_s=0.5
    )
    adapter._model = _FakeParakeetModel("invented english words")
    events = []

    async def emit(e):
        events.append(e)

    async def slow():
        async for chunk in audio_of(tone(10.0)):
            yield chunk
            await asyncio.sleep(0.03)

    config = SessionConfig(audio_format=FORMAT, language="en", commit="early")
    await adapter.run_session(config, slow(), emit)
    said = texts(events)
    # Captions commit early, before the guard has heard enough: those words
    # are Parakeet's own. From the verdict on, the marker and nothing else.
    assert said[-1] == "[Japanese speech]"
    assert said.count("[Japanese speech]") == 1
    assert "invented" not in said[-1]


@pytest.mark.asyncio
async def test_the_detector_loaded_from_a_directory_goes_with_the_idle_unload(monkeypatch):
    loads = []

    def load(model_dir, threads=1):
        loads.append((model_dir, threads))
        return lambda window: ("ko", 0.95)

    monkeypatch.setattr("myna.testbed.parakeet.whisper_detector", load)
    adapter = ParakeetAdapter(streaming=False, language_guard_model="/detector")
    adapter._model = _FakeParakeetModel("invented")
    assert texts(await run(adapter, tone(8.0), commit="end")) == ["[Korean speech]"]
    await adapter.unload()
    adapter._model = _FakeParakeetModel("invented")
    await run(adapter, tone(8.0), commit="end")
    assert loads == [("/detector", 1), ("/detector", 4)] * 2


@pytest.mark.asyncio
async def test_a_cue_and_a_quiet_voice_are_told_apart():
    seen = []

    def detect(window):
        seen.append(float(np.sqrt(np.mean(window**2))))
        return "ko", 0.9

    guard = LanguageGuard(detect)
    cue = tone(1.0, loud=0.1)
    gap = bytes(4 * 16_000 * 2)
    voice = tone(7.0, loud=0.04)
    async for _ in guard.watch(audio_of(cue, gap, voice)):
        pass
    assert await guard.settled() == "ko"
    assert len(seen) == 2
    assert min(seen) > 0.02, "the windows start at the voice, not at the cue"


@pytest.mark.asyncio
async def test_a_commit_decoded_before_the_verdict_arrived_is_not_typed():
    """A starved guest finishes the detector after a cut's decode has begun:
    the verdict must still gate that decode's words."""
    verdict_wanted = threading.Event()

    def detect(window):
        assert verdict_wanted.wait(10), "the cut's decode never began"
        return "ko", 0.95

    class Model(_FakeParakeetModel):
        def transcribe_words(self, samples, bias=None, *, display=False, on_lost=None):
            if not display:
                verdict_wanted.set()
            return super().transcribe_words(samples, bias, display=display, on_lost=on_lost)

    adapter = ParakeetAdapter(streaming=True, stream_force_cut_s=12.0, language_detector=detect)
    adapter._model = Model("invented english words")
    events = await run(adapter, tone(20.0))
    assert texts(events) == []
    assert events[-1].text == ""


def test_the_detector_does_not_spin_idle_threads_beside_the_decode(tmp_path, monkeypatch):
    # Spinning threads of a second pool took a batch final from 0.31 s to
    # 0.57 s on four cores.
    ort = pytest.importorskip("onnxruntime")
    (tmp_path / "languages.json").write_text('["en"]')
    np.save(tmp_path / "mel-filters.npy", np.zeros((80, 201), dtype=np.float32))
    seen = []
    session = types.SimpleNamespace(get_inputs=lambda: [types.SimpleNamespace(shape=[1, 80, 1000])])
    monkeypatch.setattr(
        ort, "InferenceSession", lambda path, options: seen.append(options) or session
    )
    from myna.testbed.language_guard import whisper_detector

    whisper_detector(str(tmp_path))
    assert len(seen) == 2
    for options in seen:
        assert options.get_session_config_entry("session.intra_op.allow_spinning") == "0"


class _Clock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now


def _rest():
    clock = _Clock()
    return GuardRest(clock), clock


def _sessions(rest, n, inside=True, language="en"):
    """How many of ``n`` sessions listened."""
    listened = 0
    for _ in range(n):
        if rest.due(language):
            listened += 1
            rest.heard(language, inside)
    return listened


def test_a_language_heard_three_times_stops_being_listened_for_except_one_session_in_four():
    rest, _ = _rest()
    assert _sessions(rest, 3) == 3
    assert [rest.due("en") for _ in range(9)] == [False, False, True] * 3


def test_a_probe_that_met_an_empty_session_is_owed_to_the_next_one():
    rest, _ = _rest()
    _sessions(rest, 3)
    assert [rest.due("en") for _ in range(2)] == [False, False]
    assert rest.due("en")
    rest.refund("en")
    assert rest.due("en")
    rest.heard("en", True)
    assert [rest.due("en") for _ in range(3)] == [False, False, True]


def test_an_audit_that_met_an_empty_session_is_owed_to_the_next_one():
    rest, _ = _rest()
    for _ in range(2):
        rest.due("en")
        rest.cleared("en")
    rest.due("en")
    assert rest.audit_due("en")
    rest.refund("en")
    rest.due("en")
    assert rest.audit_due("en")
    rest.due("en")
    assert not rest.audit_due("en")
    rest.refund("en")
    rest.due("en")
    assert not rest.audit_due("en")


def test_a_refund_without_a_probe_changes_nothing():
    rest, _ = _rest()
    _sessions(rest, 3)
    assert not rest.due("en")
    rest.refund("en")
    assert [rest.due("en") for _ in range(2)] == [False, True]


def test_a_first_window_outside_the_languages_makes_every_session_listen_again():
    rest, _ = _rest()
    _sessions(rest, 3)
    assert not rest.due("en")
    rest.heard("en", False)
    assert [rest.due("en") for _ in range(3)] == [True] * 3


def test_a_day_without_the_language_makes_every_session_listen_again():
    rest, clock = _rest()
    _sessions(rest, 3)
    clock.now = 3600.0
    assert not rest.due("en")
    clock.now = 3600.0 + 24 * 3600.0 + 1
    assert rest.due("en")
    assert _sessions(rest, 3) == 3


def test_another_language_setting_listens_until_it_is_confirmed_itself():
    rest, _ = _rest()
    _sessions(rest, 3)
    assert not rest.due("en")
    assert [rest.due("de") for _ in range(3)] == [True] * 3
    assert rest.due(None)


def test_a_speaker_who_switches_and_comes_back_keeps_what_was_confirmed():
    rest, _ = _rest()
    assert _sessions(rest, 3, language="en") == 3
    assert _sessions(rest, 3, language="de") == 3
    assert not rest.due("en")
    assert not rest.due("de")


def test_a_flag_in_one_language_leaves_the_others_resting():
    rest, _ = _rest()
    _sessions(rest, 3, language="en")
    _sessions(rest, 3, language="de")
    rest.heard("de", False)
    assert [rest.due("de") for _ in range(3)] == [True] * 3
    assert not rest.due("en")


@pytest.mark.asyncio
async def test_the_detector_rests_after_three_confirmed_sessions_and_a_switch_is_flagged_by_the_next_probe():
    heard = []
    spoken = ["en"]

    def detect(window):
        heard.append(spoken[0])
        return spoken[0], 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._model = _FakeParakeetModel("words")
    for _ in range(3):
        assert texts(await run(adapter, tone(8.0), commit="end")) == ["words"]
    assert len(heard) == 3
    spoken[0] = "ko"
    outcomes = [texts(await run(adapter, tone(8.0), commit="end")) for _ in range(2)]
    # The detector rests for two sessions; Korean is typed as Parakeet hears it.
    assert outcomes == [["words"]] * 2
    assert len(heard) == 3
    # The third listens, and says so: at most PROBE_EVERY - 1 sessions go unheard.
    assert texts(await run(adapter, tone(8.0), commit="end")) == ["[Korean speech]"]
    assert len(heard) == 5  # first window and second window


@pytest.mark.asyncio
async def test_unloading_the_model_makes_the_next_session_listen():
    seen = []

    def detect(window):
        seen.append(1)
        return "en", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._model = _FakeParakeetModel("words")
    for _ in range(4):
        await run(adapter, tone(8.0), commit="end")
    assert len(seen) == 3
    await adapter.unload()
    adapter._model = _FakeParakeetModel("words")
    await run(adapter, tone(8.0), commit="end")
    assert len(seen) == 4


@pytest.mark.asyncio
async def test_a_deferred_guard_listens_only_when_the_decode_was_unsure():
    heard = []

    def detect(window):
        heard.append(len(window))
        return "ko", 0.95

    for confidence, expected in ((0.9, None), (None, None), (0.4, "ko")):
        heard.clear()
        guard = LanguageGuard(detect, deferred=True)
        async for _ in guard.watch(audio_of(tone(8.0)), settle=False):
            pass
        assert await guard.settled() is None
        assert heard == []
        await guard.review(confidence)
        assert await guard.settled() == expected
        assert bool(heard) == (expected is not None)


class _UnsureModel(_FakeParakeetModel):
    def __init__(self, text, confidence):
        super().__init__(text)
        self.confidence = confidence

    def transcribe_words(self, samples, bias=None, *, display=False, on_lost=None):
        from myna.testbed import parakeet

        sink = getattr(parakeet._CHOSEN, "sink", None)
        if sink is not None:
            sink.extend([self.confidence] * 5)
        return super().transcribe_words(samples, bias, display=display, on_lost=on_lost)


@pytest.mark.asyncio
@pytest.mark.parametrize(("confidence", "outcome"), [(0.95, ["words"]), (0.4, ["[Korean speech]"])])
async def test_a_resting_session_is_heard_after_the_decode_when_parakeet_is_unsure(
    confidence, outcome
):
    spoken = ["en"]
    heard = []

    def detect(window):
        heard.append(spoken[0])
        return spoken[0], 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._model = _UnsureModel("words", 0.95)
    for _ in range(3):
        await run(adapter, tone(8.0), commit="end")
    assert len(heard) == 3
    spoken[0] = "ko"
    adapter._model = _UnsureModel("words", confidence)
    assert texts(await run(adapter, tone(8.0), commit="end")) == outcome
    assert len(heard) == (3 if confidence > 0.85 else 5)


@pytest.mark.asyncio
async def test_a_resting_streaming_session_is_not_listened_to_after_the_decode():
    heard = []
    spoken = ["en"]

    def detect(window):
        heard.append(spoken[0])
        return spoken[0], 0.95

    adapter = ParakeetAdapter(streaming=True, language_detector=detect)
    adapter._model = _UnsureModel("words", 0.4)
    for _ in range(3):
        await run(adapter, tone(8.0), commit="early")
    before = len(heard)
    spoken[0] = "ko"
    await run(adapter, tone(8.0), commit="early")
    assert len(heard) == before


def probe_of(g: float, encoder: str = "parakeet-tdt-0.6b-v3-int8") -> LanguageProbe:
    """A probe that scores the mean of the first channel."""
    weights = np.zeros(2048)
    weights[0] = 1.0
    return LanguageProbe(
        g=g, bias=0.0, mean=np.zeros(2048), scale=np.ones(2048), weights=weights, encoder=encoder
    )


def frames_of(level: float, seconds: float = 12.0) -> np.ndarray:
    frames = np.zeros((1024, int(seconds / 0.08)), dtype=np.float32)
    frames[0] = level
    return frames


def test_a_probe_scores_the_frames_after_the_onset():
    probe = probe_of(0.0)
    frames = frames_of(1.0)
    frames[0, :12] = -5.0
    assert probe.score(frames, 1.0) == pytest.approx(1.0)
    assert probe.score(frames, 0.0) < 1.0
    assert probe.score(frames_of(1.0, seconds=3.0), 2.0) is None


def test_a_probe_file_is_used_for_its_own_encoder_only(tmp_path):
    import json

    raw = {
        "version": 1,
        "encoder": "parakeet-tdt-0.6b-v3-int8",
        "frames": 88,
        "g": -7.0,
        "bias": 0.5,
        "mean": [0.0] * 2048,
        "scale": [1.0] * 2048,
        "weights": [0.0] * 2048,
    }
    (tmp_path / FILE).write_text(json.dumps(raw), encoding="utf-8")
    assert LanguageProbe.load(tmp_path, "parakeet-tdt-0.6b-v3-int8").g == -7.0
    assert LanguageProbe.load(tmp_path, "another-encoder") is None
    assert LanguageProbe.load(tmp_path / "missing", "parakeet-tdt-0.6b-v3-int8") is None
    (tmp_path / FILE).write_text(json.dumps({**raw, "weights": [0.0]}), encoding="utf-8")
    assert LanguageProbe.load(tmp_path, "parakeet-tdt-0.6b-v3-int8") is None
    (tmp_path / FILE).write_text("not json", encoding="utf-8")
    assert LanguageProbe.load(tmp_path, "parakeet-tdt-0.6b-v3-int8") is None


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("frames", "confidence", "listens"),
    [
        (frames_of(-9.0), 0.95, False),
        (frames_of(-9.0), None, False),
        (frames_of(-9.0), 0.4, True),
        (frames_of(-6.0), 0.95, True),
        (None, 0.95, True),
        (frames_of(-9.0, seconds=1.0), 0.95, True),
    ],
)
async def test_a_gated_guard_listens_when_the_probe_or_the_decode_is_not_sure(
    frames, confidence, listens
):
    heard = []

    def detect(window):
        heard.append(len(window))
        return "ko", 0.95

    guard = LanguageGuard(detect, deferred=True, probe=probe_of(-7.0))
    async for _ in guard.watch(audio_of(tone(8.0)), settle=False):
        pass
    assert heard == []
    await guard.review(confidence, frames)
    assert bool(heard) == listens
    assert (await guard.settled() == "ko") == listens


class _FramesModel(_FakeParakeetModel):
    def __init__(self, text, level, confidence=0.95):
        super().__init__(text)
        self.level = level
        self.confidence = confidence

    def transcribe_words(self, samples, bias=None, *, display=False, on_lost=None):
        from myna.testbed import parakeet

        sink = getattr(parakeet._CHOSEN, "sink", None)
        if sink is not None:
            sink.extend([self.confidence] * 5)
        frames = getattr(parakeet._FRAMES, "sink", None)
        if frames is not None and not frames:
            frames.append(frames_of(self.level))
        return super().transcribe_words(samples, bias, display=display, on_lost=on_lost)


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("level", "outcome", "listened"), [(-9.0, ["words"], False), (-6.0, ["[Korean speech]"], True)]
)
async def test_a_batch_session_is_heard_only_when_its_own_frames_say_so(level, outcome, listened):
    heard = []

    def detect(window):
        heard.append(1)
        return "ko", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._probe = probe_of(-7.0)
    adapter._rest.due("en")
    adapter._rest.scored("en", True)
    adapter._model = _FramesModel("words", level)
    events = await run(adapter, tone(8.0), commit="end")
    assert bool(heard) == listened
    assert texts(events) == outcome


@pytest.mark.asyncio
async def test_sessions_the_probe_cleared_do_not_confirm_a_language_and_every_third_is_audited(
    caplog,
):
    heard = []

    def detect(window):
        heard.append(1)
        return "en", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._probe = probe_of(-7.0)
    adapter._rest.due("en")
    adapter._rest.scored("en", True)
    adapter._model = _FramesModel("words", -9.0)
    with caplog.at_level("INFO", logger="myna.testbed.language_guard"):
        for _ in range(7):
            await run(adapter, tone(8.0), commit="end")
    assert len(heard) == 2
    assert adapter._rest._seen["en"].confirmed == 2
    audits = [r.getMessage() for r in caplog.records if "audit" in r.getMessage()]
    assert len(audits) == 2
    assert all("cleared the session" in m and "agree" in m and "DISAGREE" not in m for m in audits)


@pytest.mark.asyncio
async def test_an_audit_says_when_the_detector_flags_what_the_probe_cleared(caplog):
    def detect(window):
        return "ko", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._probe = probe_of(-7.0)
    adapter._rest.due("en")
    adapter._rest.scored("en", True)
    adapter._model = _FramesModel("words", -9.0)
    with caplog.at_level("INFO", logger="myna.testbed.language_guard"):
        for _ in range(3):
            await run(adapter, tone(8.0), commit="end")
    assert any("DISAGREE" in r.getMessage() for r in caplog.records)


def test_cleared_sessions_count_toward_the_audit_and_a_hearing_resets_it():
    rest = GuardRest()
    rest.due("en")
    assert not rest.audit_due("en")
    rest.cleared("en")
    assert not rest.audit_due("en")
    rest.cleared("en")
    assert rest.audit_due("en")
    assert not rest.audit_due("en")
    rest.cleared("en")
    rest.heard("en", inside=True)
    rest.cleared("en")
    assert not rest.audit_due("en")
    assert rest._seen["en"].confirmed == 1


@pytest.mark.asyncio
async def test_a_session_the_probe_cleared_is_heard_when_the_decode_was_unsure():
    heard = []

    def detect(window):
        heard.append(1)
        return "ko", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._probe = probe_of(-7.0)
    adapter._rest.due("en")
    adapter._rest.scored("en", True)
    adapter._model = _FramesModel("words", -9.0, confidence=0.4)
    events = await run(adapter, tone(8.0), commit="end")
    assert heard
    assert texts(events) == ["[Korean speech]"]
    adapter._model = _FramesModel("words", -9.0, confidence=0.9)
    heard.clear()
    events = await run(adapter, tone(8.0), commit="end")
    assert not heard
    assert texts(events) == ["words"]


@pytest.mark.asyncio
async def test_the_detector_is_held_back_only_from_a_language_the_probe_last_cleared():
    heard = []

    def detect(window):
        heard.append(1)
        return "ko", 0.95

    adapter = ParakeetAdapter(streaming=False, language_detector=detect)
    adapter._probe = probe_of(-7.0)
    for level, listens in (
        (-9.0, True),
        (-9.0, False),
        (-6.0, True),
        (-6.0, True),
        (-9.0, True),
        (-9.0, False),
    ):
        heard.clear()
        adapter._model = _FramesModel("words", level)
        await run(adapter, tone(8.0), commit="end")
        assert bool(heard) == listens, level
