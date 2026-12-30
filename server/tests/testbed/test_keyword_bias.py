"""Keyword biasing matcher: tokenisation into the model's own subwords, the
match automaton, and the re-ranking rule, over a toy vocabulary."""

from __future__ import annotations

import pytest
from hypothesis import given
from hypothesis import strategies as st

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.testbed.keyword_bias import (
    CORRECT_BELOW_CONFIDENCE,
    ROOT,
    KeywordBias,
    _edits,
    _edits_within,
    keyword_bias,
    keyword_corrector,
    near_misses,
    prompt_with_keywords,
    scored_near_misses,
    sounds_like,
)

# As _load_vocab returns it: "▁" already a space, blank spelt as in vocab.txt.
VOCAB = [
    "<unk>",
    " ",
    " S",
    " Si",
    "o",
    "ob",
    "bhan",
    "han",
    " si",
    "h",
    "a",
    "n",
    " the",
    " New",
    " York",
    "b",
    " Y",
    "ak",
    "am",
    " Sio",
    "Si",
    "<|nospeech|>",
    "<blk>",
]
BLANK = len(VOCAB) - 1
ID = {token: i for i, token in enumerate(VOCAB)}


def _candidates(bias, state):
    """Token ids that extend a match from ``state``."""
    return bias._offer(state)[0]


def _bias(*keywords: str, boost: float = 1.0) -> KeywordBias:
    bias = keyword_bias(keywords, VOCAB, BLANK, boost_per_char=boost)
    assert bias is not None
    return bias


def _walk(bias: KeywordBias, *tokens: str) -> int:
    state = ROOT
    for token in tokens:
        state, _ = bias.advance(state, ID[token])
    return state


def _logits(**scores: float) -> np.ndarray:
    logits = np.full(len(VOCAB), -50.0, dtype=np.float32)
    for token, score in scores.items():
        logits[ID[token]] = score
    return logits


def test_no_keywords_builds_nothing():
    assert keyword_bias((), VOCAB, BLANK) is None


def test_a_keyword_the_vocab_cannot_spell_builds_nothing():
    assert keyword_bias(("Zoë",), VOCAB, BLANK) is None


@pytest.mark.parametrize("keyword", ["<unk>", "<blk>", "<|nospeech|>"])
def test_special_tokens_never_spell_a_keyword(keyword):
    assert keyword_bias((keyword,), VOCAB, BLANK) is None


def test_every_segmentation_the_vocab_allows_is_a_path():
    bias = _bias("Siobhan")
    for path in ((" Si", "o", "bhan"), (" Si", "ob", "han"), (" Sio", "b", "h", "a", "n")):
        assert bias.complete(_walk(bias, *path)), path


def test_a_keyword_matches_only_at_a_word_start():
    bias = _bias("Siobhan")
    assert ID["ob"] not in _candidates(bias, ROOT)
    assert ID[" Si"] in _candidates(bias, ROOT)


def test_a_lowercase_keyword_also_matches_capitalised():
    bias = _bias("siobhan")
    assert bias.complete(_walk(bias, " si", "ob", "han"))
    assert bias.complete(_walk(bias, " Si", "ob", "han"))


def test_a_capitalised_keyword_does_not_match_lowercase():
    bias = _bias("Siobhan")
    assert ID[" si"] not in _candidates(bias, ROOT)


def test_inner_whitespace_is_normalised():
    bias = _bias("  New   York ")
    assert bias.complete(_walk(bias, " New", " York"))


def test_a_prefix_is_not_complete():
    bias = _bias("Siobhan")
    state = _walk(bias, " Si", "ob")
    assert state != ROOT
    assert not bias.complete(state)
    assert not bias.complete(ROOT)


def test_extending_a_match_is_reported():
    bias = _bias("Siobhan")
    state, extended = bias.advance(_walk(bias, " Si"), ID["ob"])
    assert extended
    assert state == _walk(bias, " Si", "ob")


def test_a_token_off_the_path_breaks_the_match_back_to_the_root():
    bias = _bias("Siobhan")
    assert bias.advance(_walk(bias, " Si", "ob"), ID[" the"]) == (ROOT, False)


def test_a_break_can_start_another_keyword():
    bias = _bias("New Yak", "York")
    state, extended = bias.advance(_walk(bias, " New"), ID[" York"])
    assert not extended
    assert bias.complete(state)


def test_a_bare_word_boundary_can_be_followed_by_a_fresh_start():
    bias = _bias("Siobhan")
    state, extended = bias.advance(_walk(bias, " "), ID[" Si"])
    assert not extended
    assert state == _walk(bias, " Si")


def test_a_break_follows_the_longest_suffix_still_matching():
    bias = _bias("New Yak", "Yam")
    state, extended = bias.advance(_walk(bias, " New", " Y"), ID["am"])
    assert not extended
    assert bias.complete(state)


def test_a_partial_match_offers_its_continuations_and_new_word_starts():
    bias = _bias("New Yak", "Yam", "Siobhan")
    offered = set(_candidates(bias, _walk(bias, " New", " Y")).tolist())
    assert {ID["ak"], ID["am"], ID[" Si"], ID[" New"]} <= offered
    assert ID["ob"] not in offered


def test_a_completed_keyword_offers_new_word_starts_only():
    bias = _bias("Siobhan")
    offered = set(_candidates(bias, _walk(bias, " Si", "ob", "han")).tolist())
    assert offered == set(_candidates(bias, ROOT).tolist())


def test_blank_is_never_a_candidate():
    bias = _bias("Siobhan", "New York")
    state = _walk(bias, " Si")
    assert BLANK not in _candidates(bias, ROOT)
    assert BLANK not in _candidates(bias, state)


def test_rerank_prefers_a_candidate_within_its_bonus():
    bias = _bias("Siobhan", boost=3.0)
    # " Si" spells two keyword characters: 0 + 2 * 3 beats 5.
    assert bias.rerank(ROOT, _logits(**{" the": 5.0, " Si": 0.0}), ID[" the"]) == ID[" Si"]


def test_rerank_keeps_the_argmax_beyond_the_bonus():
    bias = _bias("Siobhan", boost=3.0)
    assert bias.rerank(ROOT, _logits(**{" the": 6.5, " Si": 0.0}), ID[" the"]) == ID[" the"]


def test_rerank_needs_a_strict_win():
    bias = _bias("Siobhan", boost=3.0)
    logits = _logits(**{" the": 6.0, " Si": 0.0})
    assert bias.rerank(ROOT, logits, ID[" the"]) == ID[" the"]


def test_the_bonus_grows_with_the_characters_a_token_spells():
    bias = _bias("Siobhan", boost=1.0)
    logits = _logits(**{" the": 2.5, " S": 1.0, " Si": 0.5, " Sio": -0.4})
    # " S" 1+1=2, " Si" 0.5+2=2.5 (a tie loses), " Sio" -0.4+3=2.6 wins.
    assert bias.rerank(ROOT, logits, ID[" the"]) == ID[" Sio"]


def test_a_bare_word_boundary_counts_as_one_character():
    bias = _bias("Siobhan", boost=1.0)
    assert bias.rerank(ROOT, _logits(**{" the": 0.5, " ": 0.0}), ID[" the"]) == ID[" "]
    assert bias.rerank(ROOT, _logits(**{" the": 1.5, " ": 0.0}), ID[" the"]) == ID[" the"]


def test_rerank_continues_a_partial_match():
    bias = _bias("Siobhan", boost=1.0)
    state = _walk(bias, " Si")
    logits = _logits(**{" the": 1.0, "ob": 0.0})
    assert bias.rerank(state, logits, ID[" the"]) == ID["ob"]


def test_the_argmax_itself_is_kept_when_it_is_the_best_candidate():
    bias = _bias("Siobhan", boost=1.0)
    logits = _logits(**{" Sio": 9.0})
    assert bias.rerank(ROOT, logits, ID[" Sio"]) == ID[" Sio"]


def test_a_rival_beats_the_argmax_unboosted_or_leaves_it():
    bias = _bias("Siobhan", boost=1.0)
    close = _logits(**{" Sio": 9.0, " Si": 8.0})
    assert bias.rerank(ROOT, close, ID[" Sio"]) == ID[" Sio"]
    assert bias.rerank(ROOT, close, ID[" Sio"], rival=True) == ID[" Si"]
    far = _logits(**{" Sio": 9.0, " Si": 6.0})
    assert bias.rerank(ROOT, far, ID[" Sio"], rival=True) == ID[" Sio"]


def _correct(keywords, *pieces):
    """Run ``correct`` over (token, confidence) pairs; tokens time 0.1 s apart."""
    tokens = [token for token, _ in pieces]
    confidences = [confidence for _, confidence in pieces]
    timestamps = [0.1 * i for i in range(len(tokens))]
    return _bias(*keywords).correct(tokens, timestamps, confidences)


def test_a_word_spelt_as_a_keyword_but_for_accents_and_case_takes_its_spelling():
    assert _correct(["Siobhan", "Sepúlveda"], (" the", 0.99), (" sepulveda", 0.99)) == (
        [" the", " Sepúlveda"],
        pytest.approx([0.0, 0.1]),
    )


def test_a_lowercase_keyword_keeps_the_capital_it_was_written_with():
    assert _correct(["Siobhan", "asparagus"], (" Asparagus", 0.99))[0] == [" Asparagus"]


def test_an_unsure_word_one_edit_from_a_keyword_becomes_it():
    assert _correct(["Siobhan"], (" Sio", 0.95), ("bhn", 0.5), (",", 0.99), (" the", 0.9)) == (
        [" Siobhan,", " the"],
        pytest.approx([0.0, 0.3]),
    )


def test_a_confident_word_is_never_corrected():
    tokens = [(" Sio", 0.95), ("bhn", 0.85)]
    assert _correct(["Siobhan"], *tokens)[0] == [" Sio", "bhn"]


def test_a_long_word_may_be_two_edits_away():
    assert _correct(["Siobhan", "Noirtier"], (" Noartyer", 0.5))[0] == [" Noirtier"]


def test_a_short_word_two_edits_away_is_left_alone():
    # "Minya" for "Myna", heard live 2026-10-13: two edits on five letters
    # reach too many ordinary words to correct without a false hit.
    assert _correct(["Siobhan", "Myna"], (" Minya", 0.1))[0] == [" Minya"]


def test_a_four_letter_word_one_vowel_away_from_a_keyword_becomes_it():
    # github.com/canonical/myna/issues/131: Parakeet wrote "Evan" for "Evyn".
    assert _correct(["Siobhan", "Evyn"], (" Evan", 0.4))[0] == [" Evyn"]


def test_a_four_letter_word_the_decoder_was_half_sure_of_is_left_alone():
    # "done" at 0.55 became the keyword tier's distractor "Dene" at the 0.8 gate.
    assert _correct(["Siobhan", "Evyn"], (" Evan", 0.55))[0] == [" Evan"]
    assert _correct(["Siobhan", "Evyn"], (" Evan", 0.95))[0] == [" Evan"]


def test_a_four_letter_word_one_consonant_away_is_left_alone():
    assert _correct(["Siobhan", "Kivu"], (" Kibu", 0.1))[0] == [" Kibu"]
    assert _correct(["Siobhan", "Evyn"], (" Ewyn", 0.1))[0] == [" Ewyn"]


def test_a_four_letter_word_with_a_letter_more_or_less_is_left_alone():
    assert _correct(["Siobhan", "Evyn"], (" Evans", 0.1))[0] == [" Evans"]
    assert _correct(["Siobhan", "Evyn"], (" Evn", 0.1))[0] == [" Evn"]


def test_a_three_letter_word_is_never_fuzzy_corrected():
    assert _correct(["Siobhan", "Evyn"], (" Eva", 0.1))[0] == [" Eva"]


def test_a_word_equally_close_to_two_keywords_is_left_alone():
    assert _correct(["Siobhan", "Siobhen", "Siobhun"], (" Siobhin", 0.1))[0] == [" Siobhin"]


def test_a_phrase_keyword_is_not_a_correction_target():
    assert _correct(["Siobhan", "New York"], (" Yorke", 0.1))[0] == [" Yorke"]


def test_words_that_spell_a_keyword_together_become_it():
    assert _correct(
        ["Siobhan", "PulseAudio"], (" pulse", 0.99), (" audio", 0.99), (" is", 0.99)
    ) == (
        [" PulseAudio", " is"],
        pytest.approx([0.0, 0.2]),
    )


def test_a_joined_keyword_keeps_the_last_words_punctuation():
    pieces = [(" the", 0.99), (" Pulse", 0.99), (" Audio", 0.99), (".", 0.99)]
    assert _correct(["Siobhan", "PulseAudio"], *pieces)[0] == [" the", " PulseAudio."]


def test_three_words_may_spell_a_keyword():
    pieces = [(" test", 0.99), (" fling", 0.99), (" er", 0.99)]
    assert _correct(["Siobhan", "Testflinger"], *pieces)[0] == [" Testflinger"]


def test_punctuation_between_words_keeps_them_apart():
    pieces = [(" pulse", 0.99), (",", 0.99), (" audio", 0.99)]
    assert _correct(["Siobhan", "PulseAudio"], *pieces)[0] == [" pulse", ",", " audio"]


def test_words_spelling_more_than_a_keyword_are_left_alone():
    pieces = [(" pulse", 0.99), (" audios", 0.99)]
    assert _correct(["Siobhan", "PulseAudio"], *pieces)[0] == [" pulse", " audios"]


def test_a_word_with_no_letters_is_left_alone():
    assert _correct(["Siobhan"], (" 42", 0.1))[0] == [" 42"]


def test_a_corrector_needs_no_model_vocabulary():
    corrector = keyword_corrector(["Siobhan"])
    assert corrector is not None
    assert corrector.correct([" Siobhn,"], [0.0], [0.1]) == ([" Siobhan,"], [0.0])


def test_corrections_name_the_words_each_replacement_spans():
    corrector = keyword_corrector(["Siobhan", "PulseAudio"])
    assert corrector is not None
    words = [" the", " pulse", " audio.", " Siobhn"]
    assert corrector.corrections(words, [0.99, 0.99, 0.99, 0.1]) == [
        (1, 3, " PulseAudio."),
        (3, 4, " Siobhan"),
    ]


def test_a_corrector_without_a_one_word_keyword_is_none():
    assert keyword_corrector(["New York", " "]) is None


def test_near_misses_pair_one_word_runs_within_reach_and_split_spellings():
    # "pulse audio" exactly is left to `correct`'s join; one edit off is not.
    words = [" the", " Kalico", " pulse", " audios.", " Siobhan"]
    found = near_misses(words, ["Kaliko", "PulseAudio", "Siobhan"])
    assert (1, 2, "Kaliko") in found
    assert (2, 4, "PulseAudio") in found
    assert all(first != 4 for first, _, _ in found)  # already a keyword
    assert not any(k == "Kaliko" and first == 0 for first, _, k in found)


@pytest.mark.parametrize(
    ("a", "b"),
    [
        ("calico", "kaliko"),
        ("siobhn", "siobhan"),
        ("pulseaudios", "pulseaudio"),
        ("interdicted", "entered"),
        ("", "abc"),
        ("abc", ""),
        ("kernel", "kennel"),
        ("myna", "minya"),
    ],
)
def test_edits_within_agrees_with_the_full_distance(a, b):
    for limit in range(5):
        assert _edits_within(a, b, limit) == (_edits(a, b) <= limit)


@given(st.text("abc", max_size=9), st.text("abc", max_size=9), st.integers(0, 4))
def test_edits_within_agrees_with_the_full_distance_everywhere(a, b, limit):
    assert _edits_within(a, b, limit) == (_edits(a, b) <= limit)


def test_a_short_keyword_is_a_candidate_one_edit_away_only():
    words = [" in", " that", " was", " mian", " Taitt"]
    found = near_misses(words, ["mien", "Tait"])
    assert found == [(3, 4, "mien"), (4, 5, "Tait")]


# --- Near misses decided by a decoder's score of the whole text -------------


def _scorer(scores: dict[str, float]):
    seen: list[list[str]] = []

    def score(texts: list[str]) -> list[float]:
        seen.append(texts)
        return [scores.get(t, -100.0) for t in texts]

    return score, seen


def test_a_near_miss_the_decoder_nearly_supports_becomes_the_keyword():
    words = [" I", " use", " pype", " wire."]
    score, seen = _scorer({"I use pype wire.": -10.0, "I use PipeWire.": -14.0})

    assert scored_near_misses(words, ("PipeWire",), score) == [(2, 4, " PipeWire.")]
    assert seen[0][0] == "I use pype wire.", "the text as decoded is scored first"


def test_a_near_miss_the_decoder_rejects_stays_as_heard():
    # 8 letters: a margin of -1.0 nats per letter or worse refuses it.
    score, _ = _scorer({"I use pype wire.": -10.0, "I use PipeWire.": -18.0})

    assert scored_near_misses([" I", " use", " pype", " wire."], ("PipeWire",), score) == []


def test_overlapping_near_misses_keep_the_better_margin():
    words = [" pype", " wire", " plumer"]
    score, _ = _scorer(
        {"pype wire plumer": -9.0, "PipeWire plumer": -8.0, "pype WirePlumber": -8.5}
    )

    assert scored_near_misses(words, ("PipeWire", "WirePlumber"), score) == [(0, 2, " PipeWire")]


def test_a_near_miss_outside_the_editable_words_is_not_scored():
    score, seen = _scorer({})

    assert scored_near_misses([" pype", " wire"], ("PipeWire",), score, editable=range(1, 2)) == []
    assert seen == [], "no candidate, no decoder call"


def test_a_lowercase_keyword_replacing_a_capitalised_run_is_capitalised():
    score, _ = _scorer({"Pype wire works.": -10.0, "Pipewire works.": -10.0})

    assert scored_near_misses([" Pype", " wire", " works."], ("pipewire",), score) == [
        (0, 2, " Pipewire")
    ]


@pytest.mark.parametrize(
    ("heard", "keyword"),
    [
        (" miner", "Myna"),
        (" Minor,", "Myna"),
        (" Minar.", "Myna"),
        (" Minya", "Myna"),
        (" Sonya", "Sonia"),
        (" donor", "Donna"),
        (" miner", "Mynah"),
    ],
)
def test_a_word_that_sounds_like_a_keyword_is_a_near_miss(heard, keyword):
    assert near_misses([heard], [keyword]) == [(0, 1, keyword)]


@pytest.mark.parametrize("heard", [" mine", " miners", " minus", " manner", " minion", " mania"])
def test_a_word_that_only_looks_close_is_not_a_sound_alike(heard):
    assert not sounds_like([heard], "Myna")


def test_a_split_run_never_sounds_like_a_keyword():
    assert not sounds_like([" mine", " a"], "Myna")


def test_a_keyword_without_the_closing_a_sound_has_no_sound_alikes():
    assert not sounds_like([" Robbin"], "Robin")


def test_a_keyword_too_short_has_no_sound_alikes():
    assert not sounds_like([" adder"], "Ada")


def test_a_sound_alike_the_decoder_nearly_supports_becomes_the_keyword():
    score, _ = _scorer({"Open minor settings.": -10.0, "Open Myna settings.": -13.0})

    found = scored_near_misses([" Open", " minor", " settings."], ["Myna"], score)

    assert found == [(1, 2, " Myna")]


# --- Edges the first tests missed, found by mutation testing -----------------


def _corrector(*keywords):
    corrector = keyword_corrector(list(keywords))
    assert corrector is not None
    return corrector


def _unsure(words):
    return _corrector("pulseaudio", "iPhone", "Kernel", "Abcdefghij").corrections(
        words, [0.5] * len(words)
    )


def test_joined_words_keep_the_capital_a_lowercase_keyword_lacks():
    assert _unsure([" Pulse", " audio"]) == [(0, 2, " Pulseaudio")]


def test_joined_words_do_not_capitalise_a_keyword_with_its_own_capital():
    assert _unsure([" I", "phone"]) == [(0, 2, " iPhone")]
    assert _unsure([" Iphone"]) == [(0, 1, " iPhone")]


def test_a_joined_keyword_keeps_the_first_words_space_and_opening_punctuation():
    assert _unsure([" (pulse", "audio"]) == [(0, 2, " (pulseaudio")]


def test_a_middle_word_may_not_close_with_punctuation():
    assert _unsure([" pul", " se,", " audio"]) == []


def test_a_middle_word_may_not_open_with_punctuation():
    assert _unsure([" pul", " (se", " audio"]) == []


def test_the_last_of_three_words_closes_the_joined_keyword():
    assert _unsure([" pul", " se", " audio."]) == [(0, 3, " pulseaudio.")]


def test_a_word_on_the_edge_of_confidence_is_not_corrected():
    corrector = _corrector("Kernel")
    assert corrector.corrections([" kernal"], [CORRECT_BELOW_CONFIDENCE]) == []
    assert corrector.corrections([" kernal"], [CORRECT_BELOW_CONFIDENCE - 0.01]) == [
        (0, 1, " Kernel")
    ]


def test_the_closer_of_two_keywords_wins_wherever_it_comes():
    corrector = _corrector("Abcdefghyz", "Abcdefghiz")
    found = corrector.corrections([" abcdefghij"], [0.1])
    assert found == [(0, 1, " Abcdefghiz")]


def test_a_keyword_too_different_in_length_does_not_hide_a_later_one():
    corrector = _corrector("Abcdefghijklmnop", "Kernel")
    assert corrector.corrections([" kernal"], [0.1]) == [(0, 1, " Kernel")]


def test_a_long_word_never_reaches_a_keyword_three_edits_away():
    corrector = _corrector("Abcdefghij")
    assert corrector.corrections([" abcdefgxyz"], [0.1]) == []


def test_words_before_a_correction_come_through_whole():
    corrector = _corrector("Kernel")
    tokens = [" the", " quick", " kernal"]
    assert corrector.correct(tokens, [0.0, 0.1, 0.2], [0.99, 0.99, 0.1]) == (
        [" the", " quick", " Kernel"],
        [0.0, 0.1, 0.2],
    )


def test_words_after_the_last_correction_come_through_whole():
    corrector = _corrector("Kernel")
    tokens = [" the", " quick", " brown"]
    assert corrector.correct(tokens, [0.0, 0.1, 0.2], [0.99] * 3) == (tokens, [0.0, 0.1, 0.2])


def test_the_automaton_offers_the_same_arrays_each_time_it_is_asked():
    bias = _bias("Siobhan")
    assert bias._offer(ROOT) is bias._offer(ROOT)


def test_a_three_letter_keyword_is_a_candidate():
    assert near_misses([" cut"], ["Cat"]) == [(0, 1, "Cat")]


def test_a_two_letter_keyword_is_not_a_candidate():
    assert near_misses([" ax"], ["Ox"]) == []


def test_a_phrase_keyword_is_not_a_candidate():
    assert near_misses([" newyorks"], ["New York"]) == []


def test_three_words_may_be_one_near_miss():
    assert near_misses([" pu", " l", " sa"], ["Pulse"]) == [(0, 3, "Pulse")]


def test_a_word_with_no_letters_does_not_end_the_search_for_longer_runs():
    assert (0, 2, "Pulse") in near_misses([" -", " pulze"], ["Pulse"])


def test_a_sound_alike_is_only_for_a_word_on_its_own():
    assert near_misses([" miner", " zzzzzzzzzz"], ["Myna"]) == [(0, 1, "Myna")]


def test_a_run_that_spells_one_keyword_is_still_tried_against_the_rest():
    assert near_misses([" pul", " se"], ["Pulse", "Pulsa"]) == [(0, 2, "Pulsa")]


def test_a_sound_alike_of_two_keywords_is_a_near_miss_of_both():
    assert near_misses([" miner"], ["Myna", "Mina"]) == [(0, 1, "Myna"), (0, 1, "Mina")]


def test_a_word_may_be_as_long_as_half_the_keyword_longer():
    assert near_misses([" abcdefghi" + "jkl"], ["Abcdefghi"]) == [(0, 1, "Abcdefghi")]
    assert near_misses([" abcdefg" + "hij"], ["Abcdefg"]) == [(0, 1, "Abcdefg")]


def test_a_two_word_run_is_one_edit_from_a_long_keyword_at_most():
    assert (0, 2, "Abcdefghij") not in near_misses([" abcd", " xxefghij"], ["Abcdefghij"])


def test_a_near_miss_keeps_the_keywords_case_when_the_run_is_lowercase():
    score, _ = _scorer({"I use mina.": -10.0, "I use myna.": -10.0})
    assert scored_near_misses([" I", " use", " mina."], ["myna"], score) == [(2, 3, " myna.")]


def test_a_capital_keyword_is_not_changed_by_a_capitalised_run():
    score, _ = _scorer({"Iphon": -10.0, "iPhone": -10.0})
    assert scored_near_misses([" Iphon"], ["iPhone"], score) == [(0, 1, " iPhone")]


def test_a_better_run_that_overlaps_does_not_hide_a_later_one():
    words = [" pype", " wire", " plumer"]
    score, _ = _scorer(
        {
            "pype wire plumer": -9.0,
            "PipeWire plumer": -8.0,
            "pype WirePlumber": -8.5,
            "pype wire Plummer": -9.5,
        }
    )
    found = scored_near_misses(words, ("PipeWire", "WirePlumber", "Plummer"), score)
    assert found == [(0, 2, " PipeWire"), (2, 3, " Plummer")]


def test_a_run_after_another_is_scored_with_the_words_around_it_unchanged():
    words = [" I", " use", " pype", " wire", " and", " mina", " today"]
    score, seen = _scorer({})
    scored_near_misses(words, ["PipeWire", "Myna"], score)
    assert "I use pype wire and Myna today" in seen[0]
    assert seen[0][0] == "I use pype wire and mina today"
    assert "I use PipeWire and mina today" in seen[0]


def test_two_far_apart_near_misses_are_both_taken():
    words = [" I", " pype", " wire", " and", " mina", " today"]
    score, _ = _scorer(
        {
            "I pype wire and mina today": -10.0,
            "I PipeWire and mina today": -10.0,
            "I pype wire and Myna today": -10.0,
        }
    )
    found = scored_near_misses(words, ["PipeWire", "Myna"], score)
    assert sorted(found) == [(1, 3, " PipeWire"), (4, 5, " Myna")]


def test_an_editable_range_does_not_stop_the_search_at_its_first_miss():
    words = [" pype", " wire", " and", " mina"]
    score, _ = _scorer({"pype wire and mina": -10.0, "pype wire and Myna": -10.0})
    found = scored_near_misses(words, ["PipeWire", "Myna"], score, editable=range(3, 4))
    assert found == [(3, 4, " Myna")]


def test_a_prompt_gets_the_first_few_keywords_after_it():
    assert prompt_with_keywords("Hello.", ["Myna", " Pipe  Wire "]) == ("Hello. Myna, Pipe Wire.")
    assert prompt_with_keywords(None, ["Myna"]) == "Myna."
    assert prompt_with_keywords("Hello.", []) == "Hello."
    assert prompt_with_keywords(None, []) is None
    many = [f"w{i}" for i in range(20)]
    listed = prompt_with_keywords(None, many) or ""
    assert listed.count(",") == 8 - 1


def test_a_keyword_with_its_possessive_is_not_a_near_miss():
    assert near_misses([" became", " Newsome's", " wife"], ["Newsome"]) == []
    assert near_misses([" became", " Newsome\u2019s", " wife"], ["Newsome"]) == []
    assert near_misses([" became", " Newsome", " wife"], ["Newsome"]) == []
    assert near_misses([" a", " Newsomes", " wife"], ["Newsome"]) == [(1, 2, "Newsome")]


def test_the_corrector_leaves_a_keyword_with_its_possessive_alone():
    corrector = keyword_corrector(["Congal", "Newsome"])
    for word in (" Congal's", " Newsome\u2019s"):
        assert corrector.corrections([" army", word, " wife"], [1.0, 0.3, 1.0]) == []
