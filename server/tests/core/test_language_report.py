"""The language an utterance was heard in: tags, stamping, text detection and
the IE115 frames that carry it."""

import pytest

from myna.core import Disposition, TranscriptionDone, TranscriptionFinal, TranscriptionProgress
from myna.core.language import LanguageReport, detect_text, primary
from myna.core.wire_ie115 import Ie115Encoder


@pytest.mark.parametrize(
    ("tag", "code"),
    [
        ("es-ES", "es"),
        ("zh_CN", "zh"),
        ("YUE", "yue"),
        ("auto", None),
        ("nospeech", None),
        ("", None),
        (None, None),
    ],
)
def test_primary_is_the_bare_lower_case_code(tag, code):
    assert primary(tag) == code


async def _stamped(*heard_then_events):
    seen = []

    async def sink(event):
        seen.append(event)

    report = LanguageReport(sink)
    for item in heard_then_events:
        if isinstance(item, str) or item is None:
            report.hear(item)
        else:
            await report(item)
    return seen


async def test_text_drafts_and_done_carry_what_was_heard_before_them():
    seen = await _stamped(
        TranscriptionFinal(text="a"),
        "es-ES",
        TranscriptionFinal(text="b"),
        TranscriptionFinal(text="c", disposition=Disposition.UNSTABLE),
        TranscriptionProgress(),
        None,
        TranscriptionDone(text="b"),
    )
    assert [getattr(e, "language", "-") for e in seen] == [None, "es", "es", "-", "es"]


def test_a_text_is_named_by_its_function_words():
    es = "Esto parece tener sentido, ya que en la Tierra no se percibe su movimiento"
    assert detect_text(es) == "es"
    assert (
        detect_text("Unfortunately, studying traffic flow is difficult because of the drivers")
        == "en"
    )
    assert detect_text("Помимо соревнований в среду он принимал участие в двух заездах") == "ru"
    assert detect_text("Спільне світло їх не було достатнім, що вони і знали") == "uk"


def test_spanish_is_told_from_portuguese_and_a_short_english_reply_is_named():
    es = "Se recomienda enfáticamente a los viajeros que se informen sobre cualquier riesgo"
    pt = "Recomenda-se enfaticamente aos viajantes que se informem sobre qualquer risco do clima"
    assert detect_text(es) == "es"
    assert detect_text(pt) == "pt"
    assert detect_text("Yes, thanks.") == "en"
    assert detect_text("I think so.") == "en"
    assert detect_text("Merci beaucoup.") is None


def test_no_prefix_of_an_english_sentence_is_named_hungarian():
    """ "Minya is a" scored hu (a, is) and the verdict stuck for the whole
    dictation, so its English steps never ran (history 1797003850)."""
    words = ["Minya", "is", "a", "speech", "to", "text", "application."]
    for n in range(1, len(words) + 1):
        assert detect_text(" ".join(words[:n])) in (None, "en"), words[:n]


def test_a_text_that_is_not_clear_names_no_language():
    assert detect_text("Hello") is None
    assert detect_text("Myna Parakeet Nemotron") is None
    assert detect_text("la casa", among=frozenset({"en"})) is None


def test_the_wire_carries_the_language_of_committed_text_and_completion_only_when_known():
    encoder = Ie115Encoder()
    delta = encoder.frames(TranscriptionFinal(text="hola", language="es"))[-1]
    done = encoder.frames(TranscriptionDone(text="hola", language="es"))[-1]
    assert delta["language"] == done["language"] == "es"
    assert "language" not in Ie115Encoder().frames(TranscriptionDone(text="hi"))[-1]
