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


_ENGLISH = (
    "We meet on on Tuesday. Dear Sam, New Line, thanks. It costs 25 euros and 50 cents. "
    "The meeting is at half past four on the third of March."
)
_DUTCH = "het is niet de een van dat het niet de een van dat het is niet"


async def _quiet(event):
    return None


def test_english_text_with_digits_and_a_spoken_command_is_english():
    assert detect_text(" Dear Sam, New Line, thanks. It costs 25 euros and 50 cents.") == "en"
    assert detect_text(_ENGLISH) == "en"


def test_one_odd_window_does_not_change_the_language_held():
    report = LanguageReport(_quiet)
    report.see(_ENGLISH)
    assert report.language == "en"
    report.see("de een niet het van is")
    report.see(_DUTCH)
    assert report.language == "en", "one window of another language is not a switch"
    report.see(_ENGLISH)
    report.see(_DUTCH)
    assert report.language == "en", "nor is one that an English window separates from the next"


def test_two_windows_in_a_row_of_another_language_switch_it():
    report = LanguageReport(_quiet)
    report.see(_ENGLISH)
    report.see(_DUTCH)
    report.see(_DUTCH)
    assert report.language == "nl"


def test_a_short_window_never_switches_a_held_language():
    report = LanguageReport(_quiet)
    report.see(_ENGLISH)
    for _ in range(3):
        report.see("het is niet de een")
    assert report.language == "en"


def test_the_tail_fragment_that_read_as_dutch_in_ci_keeps_english():
    """Run 158034045976: the decode of " Point five out of ten." named nl and
    the commit before it, English, went out with that label."""
    report = LanguageReport(_quiet)
    report.see(
        " The meeting is at half past four on the 3rd of March. The score was 3.5 out of ten."
    )
    report.see(" Point five out of ten.")
    assert report.language == "en"
