"""A (model, engine) pair as it travels in ``transcription.model``."""

import pytest

from myna.server.pairs import CPU, GPU, Pair, parse_pair


def test_bare_id_has_no_engine():
    assert parse_pair("base") == Pair("base", None)


@pytest.mark.parametrize("engine", [CPU, GPU])
def test_engine_suffix_is_split_off(engine):
    assert parse_pair(f"base@{engine}") == Pair("base", engine)


def test_text_round_trips():
    for text in ("base", "base@cpu", "base@gpu"):
        assert str(parse_pair(text)) == text


def test_an_at_sign_inside_a_model_id_is_not_an_engine():
    assert parse_pair("org@rev/model") == Pair("org@rev/model", None)
    assert parse_pair("org@rev/model@gpu") == Pair("org@rev/model", GPU)


def test_unknown_engine_stays_part_of_the_id():
    assert parse_pair("base@tpu") == Pair("base@tpu", None)


def test_resolved_fills_the_default_engine():
    assert Pair("base", None).resolved(GPU) == Pair("base", GPU)
    assert Pair("base", CPU).resolved(GPU) == Pair("base", CPU)


def test_device_names_the_adapter_device():
    assert Pair("base", CPU).device == "cpu"
    assert Pair("base", GPU).device == "cuda"
    assert Pair("base", None).device is None
