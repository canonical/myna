"""Greedy Whisper decoding over a one-step engine, against a scripted one."""

from __future__ import annotations

import math

import numpy as np
import pytest
from _amd_npu_fakes import FakeEngine, tokenizer

from myna.testbed.amd_npu import decode as d
from myna.testbed.amd_npu.frontend import N_FRAMES, N_MELS

EN = d.FIRST_LANGUAGE
DE = d.FIRST_LANGUAGE + 2
MEL = np.zeros((N_MELS, N_FRAMES), np.uint16)


def _decoder(tok=None):
    return d.Decoder(tok or tokenizer(), temperatures=(0.0, 0.2), log_prob_threshold=-0.5)


def _ids(tok, text):
    return tok.encode(text)


def test_a_known_language_is_fed_without_detection():
    tok = tokenizer()
    text = _ids(tok, " Hello there.")
    engine = FakeEngine(text, language=DE)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert engine.fed[-1] == [d.SOT, EN, d.TRANSCRIBE, d.NO_TIMESTAMPS, *text]
    assert len(engine.fed) == 2  # the encode, then one decode
    assert window.tokens == tuple(text)
    assert window.language == EN
    assert tok.decode(window.tokens) == " Hello there."


def test_an_unknown_language_is_detected_from_the_first_step():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " Hallo."), language=DE)

    window = _decoder(tok).decode(engine, MEL, language=None)

    assert engine.fed[-2] == [d.SOT]
    assert engine.fed[-1][:4] == [d.SOT, DE, d.TRANSCRIBE, d.NO_TIMESTAMPS]
    assert window.language == DE


def test_previous_text_goes_after_startofprev():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " more"))

    _decoder(tok).decode(engine, MEL, language=EN, prompt=[1500, 1501])

    assert engine.fed[-1][:7] == [d.SOT_PREV, 1500, 1501, d.SOT, EN, d.TRANSCRIBE, d.NO_TIMESTAMPS]


def test_special_tokens_and_timestamps_never_reach_the_text():
    tok = tokenizer()
    text = _ids(tok, " one two")
    engine = FakeEngine(text, favour={d.SOT: 100.0, 50300: 100.0, 50365 + 40: 100.0})

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert window.tokens == tuple(text)


def test_non_speech_symbols_are_suppressed():
    tok = tokenizer()
    symbol = tok.encode(" ♪")[0]
    text = _ids(tok, " la")
    engine = FakeEngine(text, favour={symbol: 100.0})

    assert _decoder(tok).decode(engine, MEL, language=EN).tokens == tuple(text)


@pytest.mark.parametrize("token", [d.BLANK, d.EOT])
def test_the_first_token_is_never_blank_or_the_end(token):
    tok = tokenizer()
    text = _ids(tok, " word")
    engine = FakeEngine(text, favour_first={token: 100.0})

    assert _decoder(tok).decode(engine, MEL, language=EN).tokens == tuple(text)


def test_prompt_and_text_share_the_448_token_context():
    tok = tokenizer()
    text = _ids(tok, " a b c d e f g h")  # never ends: a looping decode
    engine = FakeEngine(text, endless=True)

    window = _decoder(tok).decode(engine, MEL, language=EN, prompt=list(range(1500, 1510)))

    prefix = 1 + 10 + 4
    assert all(len(seq) <= d.MAX_CONTEXT for seq in engine.fed)
    assert len(window.tokens) == d.MAX_CONTEXT - prefix


def test_a_repetition_loop_is_retried_warmer_and_the_unlooped_result_kept():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " a b"), endless=True)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    runs = [seq for seq in engine.fed if d.NO_TIMESTAMPS in seq]
    assert len(runs) == 2, "one retry at 0.2"
    assert window.compression_ratio > d.COMPRESSION_RATIO_THRESHOLD


def test_an_unsure_decode_is_retried_and_the_likelier_one_kept():
    tok = tokenizer()
    text = _ids(tok, " maybe this")
    engine = FakeEngine(text, confidence=0.3)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    runs = [seq for seq in engine.fed if d.NO_TIMESTAMPS in seq]
    assert len(runs) == 2
    assert window.avg_logprob < -0.5
    assert not window.silent


def test_a_confident_decode_is_not_retried():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " sure thing"))

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert [seq for seq in engine.fed if d.NO_TIMESTAMPS in seq] == [engine.fed[-1]]
    assert window.temperature == 0.0
    # Every token, the end of text included, at about the engine's confidence
    # (suppression renormalises the rest).
    assert window.avg_logprob == pytest.approx(math.log(0.99), abs=5e-4)


def test_no_speech_with_an_unsure_decode_is_silent_and_not_retried():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " you"), no_speech=25.0, confidence=0.2)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert window.silent
    assert window.no_speech_prob > d.NO_SPEECH_THRESHOLD
    assert len([seq for seq in engine.fed if d.NO_TIMESTAMPS in seq]) == 1


def test_no_speech_with_a_confident_decode_is_kept():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " yes"), no_speech=25.0)

    assert not _decoder(tok).decode(engine, MEL, language=EN).silent


def test_the_tokenizer_knows_languages_and_non_speech_symbols():
    tok = tokenizer()
    assert tok.language_token("de") == DE
    assert tok.language_token("xx") is None
    assert tok.language_code(DE) == "de"
    assert tok.language_token("translate") is None
    assert tok.decode([*tok.encode(" a"), d.EOT, 50400]) == " a"


def test_non_speech_is_openais_list():
    """Single-token symbols, the first token of a music note, and " -" and
    " '" by name; a symbol the BPE splits is left alone."""
    tok = tokenizer()
    suppressed = tok.non_speech()
    assert len(tok.encode("-(")) > 1
    assert tok.encode("-(")[0] not in suppressed
    assert len(tok.encode("♪")) > 1
    assert tok.encode("♪")[0] in suppressed
    for symbol in (" -", " '", " #", "#", " ♪"):
        assert tok.encode(symbol)[0] in suppressed, symbol


def _window(**fields):
    base = dict(
        tokens=(),
        probabilities=(),
        language=EN,
        no_speech_prob=0.0,
        avg_logprob=-0.5,
        compression_ratio=d.COMPRESSION_RATIO_THRESHOLD,
        temperature=0.0,
        silent=False,
    )
    return d.Window(**{**base, **fields})


def test_a_window_on_both_thresholds_is_acceptable():
    decoder = _decoder()
    assert decoder._acceptable(_window())
    assert not decoder._acceptable(_window(avg_logprob=-0.51))
    assert not decoder._acceptable(_window(compression_ratio=2.41))


class _LoopThenDoubt(FakeEngine):
    """Loops confidently on the first run, then says something unsure."""

    def reset(self):
        super().reset()
        runs = sum(1 for seq in self.fed if seq)
        if runs >= 1:
            self.endless, self.confidence = False, 0.3


def test_when_every_temperature_fails_the_unlooped_result_wins():
    tok = tokenizer()
    engine = _LoopThenDoubt(_ids(tok, " a b"), endless=True)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert window.temperature == 0.2
    assert window.tokens == tuple(_ids(tok, " a b"))


def test_sampling_is_random_but_seeded():
    tok = tokenizer()
    a, b = tok.encode(" left")[0], tok.encode(" right")[0]
    prefix = [d.SOT, EN, d.TRANSCRIBE, d.NO_TIMESTAMPS]

    def firsts():
        decoder, engine = _decoder(tok), FakeEngine([], favour_first={a: 50.0, b: 50.0})
        return [decoder._run(engine, prefix, EN, 0.2).tokens[0] for _ in range(12)]

    picks = firsts()
    assert set(picks) == {a, b}
    assert firsts() == picks


def test_compression_ratio_of_nothing_is_zero():
    assert d.compression_ratio("") == 0.0
    assert d.compression_ratio("ab" * 100) > d.COMPRESSION_RATIO_THRESHOLD


# --- Per-token confidence and teacher-forced scoring (keyword correction) ---


def test_each_token_carries_the_decoders_probability():
    tok = tokenizer()
    engine = FakeEngine(_ids(tok, " Hello there."), confidence=0.9)

    window = _decoder(tok).decode(engine, MEL, language=EN)

    assert len(window.probabilities) == len(window.tokens)
    # Suppressed tokens give their share back, so a little above 0.9.
    assert window.probabilities == pytest.approx([0.9] * len(window.tokens), rel=1e-2)


def test_a_text_is_scored_over_the_encoded_window_without_the_prompt():
    tok = tokenizer()
    heard = _ids(tok, " Hello there.")
    engine = FakeEngine(heard, confidence=0.9)
    decoder = _decoder(tok)
    decoder.decode(engine, MEL, language=EN, prompt=[1500])
    other = _ids(tok, " Hello where.")

    scores = decoder.score(engine, EN, [heard, other])

    assert len(engine.encoded) == 1, "scoring reuses the window, never re-encodes"
    assert engine.fed[-1] == [d.SOT, EN, d.TRANSCRIBE, d.NO_TIMESTAMPS, *other[:-1]]
    assert scores[0] == pytest.approx(len(heard) * math.log(0.9), rel=1e-3)
    assert scores[1] < scores[0]
