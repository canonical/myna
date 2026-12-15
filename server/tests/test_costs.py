"""What a loaded copy of a pair costs, where someone measured it."""

import pytest

from myna.server.costs import GB, pair_cost


def test_a_snap_model_component_costs_what_the_adapters_own_id_does():
    assert pair_cost("whisper", "whisper-model-base", "cpu") == pair_cost(
        "whisper", "whisper-base", "cpu"
    )
    assert pair_cost("whisper", "whisper-base", "cpu") is not None


def test_a_whisper_copy_on_a_card_holds_video_memory_and_one_on_the_cpu_none():
    cpu = pair_cost("whisper", "whisper-base", "cpu")
    gpu = pair_cost("whisper", "whisper-base", "gpu")
    assert cpu.vram == 0
    assert 0 < cpu.ram < GB
    assert gpu.vram > 0
    assert gpu.ram > cpu.ram
    assert pair_cost("whisper", "whisper-large-v3", "gpu").ram == 0
    assert (
        pair_cost("whisper", "whisper-large-v3", "gpu").vram
        > pair_cost("whisper", "whisper-large-v3-turbo", "gpu").vram
    )


@pytest.mark.parametrize(
    ("model", "engine"),
    [("whisper-large-v3", "cpu"), ("whisper-tiny", "gpu"), ("whisper-base", "tpu")],
)
def test_a_whisper_pair_nobody_measured_has_no_cost(model, engine):
    assert pair_cost("whisper", model, engine) is None


def test_parakeet_on_a_card_holds_video_memory_whatever_the_precision():
    for model in ("parakeet-fp32", "parakeet-int8", "parakeet"):
        cost = pair_cost("parakeet", model, "gpu")
        assert cost.vram > 0
        assert cost.ram > 0


def test_parakeet_on_the_cpu_is_measured_only_for_the_quantised_copy():
    assert pair_cost("parakeet", "parakeet-int8", "cpu").vram == 0
    assert pair_cost("parakeet", "parakeet-int8", "cpu").ram > 0
    assert pair_cost("parakeet", "parakeet", "cpu") == pair_cost("parakeet", "parakeet-int8", "cpu")
    assert pair_cost("parakeet", "parakeet-fp32", "cpu") is None


def test_an_adapter_nobody_measured_has_no_cost():
    assert pair_cost("moonshine", "moonshine-base", "cpu") is None
