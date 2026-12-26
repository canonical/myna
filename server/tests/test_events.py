import pytest

from myna.core import (
    PHASE_PREPARING,
    PHASE_TRANSCRIBING,
    WARNING_GPU_UNAVAILABLE,
    Segment,
    TranscriptionDone,
    TranscriptionError,
    TranscriptionFinal,
    TranscriptionProgress,
    event_from_wire,
    event_to_wire,
)


@pytest.mark.parametrize(
    "event",
    [
        TranscriptionProgress(snippet="he"),
        TranscriptionProgress(),
        TranscriptionProgress(phase=PHASE_PREPARING),
        TranscriptionProgress(warning="this machine is low on memory"),
        TranscriptionFinal(text="hello world"),
        TranscriptionFinal(
            text="hello world",
            segments=(Segment(start=0.0, end=1.2, text="hello world", score=-0.1),),
        ),
        TranscriptionDone(text="hello world"),
        TranscriptionError(code="language_not_supported", message="no model for 'xx'"),
    ],
)
def test_wire_roundtrip(event):
    assert event_from_wire(event_to_wire(event)) == event


def test_wire_shape_matches_ie114_framing():
    wire = event_to_wire(TranscriptionFinal(text="hi"))
    assert wire["event"] == "transcription.final"
    assert wire["data"]["text"] == "hi"


def test_progress_phase_defaults_and_crosses_the_wire():
    assert TranscriptionProgress().phase == PHASE_TRANSCRIBING  # safe default
    wire = event_to_wire(TranscriptionProgress(phase=PHASE_PREPARING))
    assert wire["data"]["phase"] == PHASE_PREPARING
    assert event_from_wire(wire).phase == PHASE_PREPARING


def test_progress_warning_defaults_to_none_and_is_additive():
    # T10: warning is additive (default None) so old wire records / clients
    # that never saw the field still round-trip correctly.
    assert TranscriptionProgress().warning is None
    wire = event_to_wire(TranscriptionProgress(warning="low on memory"))
    assert wire["data"]["warning"] == "low on memory"
    assert event_from_wire(wire).warning == "low on memory"


def test_progress_warning_code_names_the_condition_for_the_client():
    # The text is the server's English; the code is what a client translates.
    assert TranscriptionProgress().warning_code is None
    wire = event_to_wire(
        TranscriptionProgress(warning="no GPU", warning_code=WARNING_GPU_UNAVAILABLE)
    )
    assert wire["data"]["warning_code"] == "gpu_unavailable"
    assert event_from_wire(wire).warning_code == WARNING_GPU_UNAVAILABLE


def test_progress_warning_args_carry_what_the_clients_sentence_needs():
    assert TranscriptionProgress().warning_args is None
    sent = TranscriptionProgress(
        warning="x", warning_code="unsupported_language", warning_args={"language": "ko"}
    )
    wire = event_to_wire(sent)
    assert wire["data"]["warning_args"] == {"language": "ko"}
    assert event_from_wire(wire) == sent


def test_unknown_event_is_ignored_not_rejected():
    """Additive compat (2026-07-06): a new server-side event type must not
    break a deployed client — the decoder returns None and callers skip it."""
    assert event_from_wire({"event": "transcription.replace", "data": {}}) is None


def test_session_config_wire_roundtrip():
    from myna.core import (
        AudioFormat,
        SessionConfig,
        session_config_from_wire,
        session_config_to_wire,
    )

    config = SessionConfig(
        audio_format=AudioFormat(sample_rate_hz=48_000, channels=2),
        language="en",
        prompt="dictation",
        timestamp_granularity="segment",
        keywords=("kernel", "Siobhan"),
    )
    assert session_config_from_wire(session_config_to_wire(config)) == config
    assert session_config_from_wire({}) == SessionConfig()


def test_normalize_keywords_trims_and_drops_empties():
    from myna.core.session import normalize_keywords

    assert normalize_keywords((" kernel ", "", "  ", "Siobhan")) == ("kernel", "Siobhan")


def test_normalize_keywords_enforces_entry_count():
    from myna.core.session import KEYWORDS_MAX_ENTRIES, normalize_keywords

    ok = tuple(f"word{i}" for i in range(KEYWORDS_MAX_ENTRIES))
    assert normalize_keywords(ok) == ok
    with pytest.raises(ValueError, match="keywords, at most"):
        normalize_keywords((*ok, "one_too_many"))


def test_normalize_keywords_enforces_entry_length():
    from myna.core.session import KEYWORDS_MAX_ENTRY_CHARS, normalize_keywords

    ok = "a" * KEYWORDS_MAX_ENTRY_CHARS
    assert normalize_keywords((ok,)) == (ok,)
    with pytest.raises(ValueError, match=r"exceeds .* characters") as raised:
        normalize_keywords((ok + "a",))
    assert ok not in str(raised.value)
